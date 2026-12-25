# 05 — Storage plan option (not decided)

**Status: an option written down so it isn't lost. Do not build it.** [03 — Sharing only](03-sharing-only.md), decided by the owner on 2026-12-22, still applies. On 2026-12-24 the owner asked what a OneDrive-like service would cost. This page keeps those answers. Building it needs a clear decision from the owner that replaces spec 03.

## What it would be

A place where a person keeps all their files, synced between devices, with a storage limit they pay for. Everything in [spec 04](04-live-documents-history-and-agents.md) works the same inside it. Live editing does not depend on it.

## Cost of one full 1 TB

Same prices as [spec 04, section 10](04-live-documents-history-and-agents.md#10-what-it-costs-us). R2's infrequent class costs $0.01 per GB each month, $9 per million writes, and bills every object for at least 30 days. R2's free allowance is ignored because all users share it.

| | Per month |
|---|---|
| Files in R2 | $18.50 |
| One backup copy in the infrequent class | $10 |
| List of files in Neon | $0.10 to $1 |
| **Full, nothing touched** | **about $29** |

The number of files matters as soon as they are used, because every read and write is charged. Totals include a backup write for each save. The last column keeps the backup in the standard class: in the infrequent class, ten saves would leave ten copies to pay for, about $100 instead of $10.

| Files | Each opened and saved once | Each opened and saved 10 times |
|---|---|---|
| 100,000 × 10 MB | about $30 | about $47 |
| 1,000,000 × 1 MB | about $43 | about $132 |

First upload, once, with backup: $1.35 for 100,000 files, $13.50 for 1,000,000.

Agents are the risk. One that changes every file every day adds about $54 a month in writes for 200,000 files and $270 for 1,000,000, with the backup in the standard class. Batching doesn't help, because every file really changes.

## If it is ever decided

- Price for a full account, not an average one: a full 1 TB below about $30 a month loses money. Start with 100 GB (about $3 full) or 200 GB.
- A plan includes storage **and** an activity allowance.
- Back up changed files once a night, not on every save. Use the infrequent class only for files that haven't changed for a month.
- Skip files whose content is unchanged, and list files from the database, never from R2.
- Public file links need scanning, reporting, quick removal, a separate web address and limits for new accounts first (S09-13).
- It needs new promises to users about keeping their only copy safe, legal advice, and support. Those cost more than the storage.
