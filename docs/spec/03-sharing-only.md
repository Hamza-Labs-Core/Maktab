# 03 — Sharing only

**Decided 2026-12-22 by the owner.** This replaces every promise of a cloud drive in specs 00–02, the system designs and the stories. Where they disagree with this page, this page wins.

How shared documents behave (editing together, history, review, agents, deleting) is in [04 — Live documents](04-live-documents-history-and-agents.md).

## What people get

- Files stay on the person's own computer or phone. Maktab is not a place to keep files and never says it is.
- Only a document someone chooses to share is copied to the server, so that others can open it, comment and edit it live.
- The owner keeps their own local copy. While a document is shared, the shared copy is the one people edit. The owner's app saves its changes back to the local file.
- **Stop sharing** first saves the latest version to the owner's device, then ends everyone's access. The server copy is deleted 30 days later, and the owner can share it again until then.
- In Bareed, a file too big to attach is uploaded and sent as a link that expires.

## Starting limits

These are settings on the server, not numbers fixed in the apps, so they can change without an update.

| Limit | Value |
|---|---|
| Documents a person can have shared at once | 10 |
| Size of one shared document | 25 MB |
| Bareed big files, total per person | 10 GB |
| Bareed big files, size of one file | 2 GB |
| Bareed big files, how long a link works | 30 days, then the file is deleted |

Documents other people share with you do not count toward your 10. Deleted copies do not count either. Nobody loses a shared document if a limit is lowered: they cannot share another until they are under it.

## What we no longer build

- Copying whole folders to the cloud, or keeping folders the same on several devices.
- A drive to browse, upload to and organize, or a storage plan to sell.
- "Recent cloud files" that are not shared documents.

## What stays

- Live editing, comments, version history and compare, for shared documents.
- Direct invites, share links, expiry and passwords (S06-02).
- Search and templates (S06-03). Search covers shared documents. Each app searches its own local files on the device.
- Saving edits on the device first while offline (S07-01), for shared documents.
- Maktab Sign. The document sent for signing and its proof are kept as signing records, not as someone's storage, and do not count toward the 10.

The merged database tables for items, folders, versions and quotas stay as they are. A shared document is one item in the person's workspace, and folders have no screen.

## Looking after what is shared

A smaller promise is still a promise: a shared document must not be lost.

- A backup of the database every night, kept outside the database provider.
- A restore test every month, on a throwaway database, that opens a restored document and checks it. A backup nobody has restored does not count.
