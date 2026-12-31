# Local mirror: from version 1 to 2, and back

The local mirror is the SQLite file in which the desktop apps keep the edits of a shared document that the server has not confirmed yet (S07-01). Version 2 adds two tables, `folder` and `entry`, from [`002_folder.sql`](../../crates/maktab-sdk/migrations/002_folder.sql). Nothing of version 1 is changed: `header`, the checkpoints, the outbox, the leases and the receipts have the same tables and the same sealed contents.

A file gets the two tables only when the library begins to follow a folder with it. A file that only has shared documents stays on version 1, and an older app can open it as before.

Nobody uses the two tables yet. The library can follow a folder, but no app or server is connected to it. Keeping whole folders the same on several devices is on the list of [what we no longer build](../spec/03-sharing-only.md#what-we-no-longer-build), and [05](../spec/05-storage-plan-option.md) says it needs a decision from the owner first. So no file is on version 2 today, unless a test or a build from before this rule made it. In such a file the tables are empty, and going back loses nothing.

## Going to version 2

- Opening a file never does it. It happens once, with the first thing that is noted about a folder that is followed, in one transaction that ends with `PRAGMA user_version=2`. If the app or the computer stops before the end, the file is still version 1 and the next note does it again.
- The key is checked when the file is opened, before anything is written. A file that cannot be opened with the key of this account is refused and left as it is.
- Two apps can use the same file. An app of version 1 that has it open goes on working until it closes, because its tables are the same. It cannot open the file again after a folder was followed.

## An older app after a newer one

This is only about a file with which a folder was followed. An app that only knows version 1 answers `Error::Recovery` for version 2. It writes nothing, and it does not make a new file in its place. The edits that wait are safe but are not sent.

**Best: install the newer app again.** It opens the file and sends what waits. Nothing else is needed.

**If the older app has to stay**, take the file back to version 1:

1. Close every app that uses the file. Wait until its `-wal` and `-shm` files are gone, or copy all three together.
2. Copy the files to another folder on the same computer. The copy is sealed with the same key and is of no use elsewhere.
3. See whether the folder tables have anything:

   ```sql
   PRAGMA user_version;            -- 2
   SELECT count(*) FROM folder;    -- 0
   SELECT count(*) FROM entry;     -- 0
   SELECT count(*) FROM outbox;    -- the edits that wait; note the number
   ```

4. In one transaction:

   ```sql
   BEGIN EXCLUSIVE;
   DROP TABLE folder;
   DROP TABLE entry;
   PRAGMA user_version=1;
   COMMIT;
   ```

5. Run `PRAGMA integrity_check;` and count the outbox again. The number must be the same. If anything is different, put the copy back.

If the two tables were not empty, the files in the folder on the computer stay where they are. Only the note of what was compared is gone. After a new update the folder is compared again from the beginning: files with the same contents are recognised, and where they differ both are kept.

The test `a_mirror_of_the_first_version_keeps_its_edits` in `crates/maktab-sdk/tests/desktop/folder.rs` takes a file back in exactly this way, reads the edits and follows a folder with it again. `only_a_folder_that_is_followed_makes_its_tables` shows that a file with shared documents stays on version 1.

## A file that is damaged

`Error::Recovery` for a file that no newer app wrote means that the key does not fit or the file is damaged. Do not delete it: edits that were not sent are only there. Keep the files, open the document from the server, and look at the kept copy with the account that made it.
