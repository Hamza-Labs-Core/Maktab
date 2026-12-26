CREATE TABLE header(id INTEGER PRIMARY KEY CHECK(id=1), seal BLOB NOT NULL) STRICT;
CREATE TABLE lease(id INTEGER PRIMARY KEY CHECK(id=1), owner BLOB NOT NULL,
 fence INTEGER NOT NULL, expires INTEGER NOT NULL, observed INTEGER NOT NULL) STRICT;
CREATE TABLE doc(id BLOB PRIMARY KEY, epoch INTEGER NOT NULL, acl INTEGER NOT NULL,
 version INTEGER NOT NULL DEFAULT 0, cursor INTEGER NOT NULL DEFAULT 0) STRICT;
-- Each immutable sealed batch contains delta, projection and manifest. Retain
-- receipts after ACK, including their payload for exact retry comparison.
CREATE TABLE outbox(op BLOB PRIMARY KEY, doc BLOB NOT NULL REFERENCES doc(id),
 epoch INTEGER NOT NULL, seq INTEGER NOT NULL, batch BLOB NOT NULL,
 state TEXT NOT NULL DEFAULT 'pending' CHECK(state IN ('pending','acked','recovery')),
 claim INTEGER, attempts INTEGER NOT NULL DEFAULT 0, due INTEGER NOT NULL DEFAULT 0,
 UNIQUE(doc,epoch,seq)) STRICT;
CREATE INDEX ready ON outbox(state,due);
CREATE TABLE inbox(doc BLOB NOT NULL REFERENCES doc(id), epoch INTEGER NOT NULL,
 seq INTEGER NOT NULL, op BLOB UNIQUE NOT NULL, delta BLOB NOT NULL,
 PRIMARY KEY(doc,epoch,seq)) STRICT;
CREATE TABLE change(seq INTEGER PRIMARY KEY, doc BLOB NOT NULL REFERENCES doc(id), kind TEXT NOT NULL) STRICT;
PRAGMA user_version=1;
