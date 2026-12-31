-- The folder on this computer that follows Drive. Names are private, so every row is
-- sealed whole: `folder` has the place in the feed and what is paused, `entry` a file.
-- Going back to a version without this: docs/runbooks/local-mirror-rollback.md.
CREATE TABLE folder(id INTEGER PRIMARY KEY CHECK(id=1), body BLOB NOT NULL) STRICT;
CREATE TABLE entry(id INTEGER PRIMARY KEY, body BLOB NOT NULL) STRICT;
PRAGMA user_version=2;
