/**
 * Real browser IndexedDB + OPFS encrypted offline collaboration journal (S05-02).
 *
 * Designed for Dedicated Web Workers across Chromium, Firefox, and WebKit:
 * - Encrypted payload blobs stored as immutable OPFS files via
 *   `navigator.storage.getDirectory()` + `FileSystemFileHandle.createSyncAccessHandle()`,
 *   verified by exact read-back length + SHA-256 BEFORE any IndexedDB metadata commit.
 * - Authenticated AES-256-GCM encryption via WebCrypto (`crypto.subtle`) with AAD bound
 *   to `(accountId, region, docId, epoch, kind, seq)` so zero plaintext touches storage.
 * - Cross-tab / cross-worker writer exclusivity and safe orphan GC coordinated via
 *   `navigator.locks` (shared lock during writes, exclusive lock during GC, per-doc
 *   `ifAvailable` writer lock) plus a monotonic `leaseFence` checked inside every
 *   IndexedDB `readwrite` transaction.
 * - Atomic `commitEpochResetAtomic` persisting the full encrypted recovery branch,
 *   switching epoch/checkpoint/peer, and pruning old-epoch outbox in ONE IDB transaction.
 */

const DB_NAME = "maktab.collab.journal.v1";
const DB_VERSION = 1;
const OPFS_DIR_NAME = "maktab-collab-opfs";
const LEASE_TTL_MS = 15_000;
const ENVELOPE_MAGIC = new Uint8Array([0x4d, 0x4b, 0x53, 0x57]); // "MKSW"

export class JournalError extends Error {
  constructor(code, message) {
    super(message || code);
    this.name = "JournalError";
    this.code = code;
  }
}

function scopeKeyOf(scope) {
  return `${scope.accountId}|${scope.region}|${scope.docId}`;
}

function toHex(bytes) {
  let out = "";
  for (let i = 0; i < bytes.length; i++) {
    out += bytes[i].toString(16).padStart(2, "0");
  }
  return out;
}

async function sha256Hex(bytes) {
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  return toHex(new Uint8Array(digest));
}

function buildAad(scope, epoch, kind, seq) {
  return new TextEncoder().encode(
    `maktab.journal.v1|${scope.accountId}|${scope.region}|${scope.docId}|${epoch}|${kind}|${seq}`
  );
}

async function sealBlob(cryptoKey, scope, epoch, kind, seq, plaintextBytes) {
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const aad = buildAad(scope, epoch, kind, seq);
  const cipherBuf = await crypto.subtle.encrypt(
    { name: "AES-GCM", iv, additionalData: aad },
    cryptoKey,
    plaintextBytes
  );
  const cipher = new Uint8Array(cipherBuf);
  const out = new Uint8Array(ENVELOPE_MAGIC.length + iv.length + cipher.length);
  out.set(ENVELOPE_MAGIC, 0);
  out.set(iv, ENVELOPE_MAGIC.length);
  out.set(cipher, ENVELOPE_MAGIC.length + iv.length);
  return out;
}

async function openBlob(cryptoKey, scope, epoch, kind, seq, sealedBytes) {
  if (sealedBytes.byteLength < ENVELOPE_MAGIC.length + 12 + 16) {
    throw new JournalError("CorruptStorage", "sealed journal blob truncated");
  }
  for (let i = 0; i < ENVELOPE_MAGIC.length; i++) {
    if (sealedBytes[i] !== ENVELOPE_MAGIC[i]) {
      throw new JournalError("CorruptStorage", "sealed journal magic mismatch");
    }
  }
  const iv = sealedBytes.subarray(ENVELOPE_MAGIC.length, ENVELOPE_MAGIC.length + 12);
  const cipher = sealedBytes.subarray(ENVELOPE_MAGIC.length + 12);
  const aad = buildAad(scope, epoch, kind, seq);
  try {
    const plainBuf = await crypto.subtle.decrypt(
      { name: "AES-GCM", iv, additionalData: aad },
      cryptoKey,
      cipher
    );
    return new Uint8Array(plainBuf);
  } catch {
    throw new JournalError("CorruptStorage", "AES-GCM authentication failed");
  }
}

function openDatabase(dbName = DB_NAME) {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open(dbName, DB_VERSION);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains("docs")) {
        db.createObjectStore("docs", { keyPath: "scopeKey" });
      }
      if (!db.objectStoreNames.contains("outbox")) {
        const store = db.createObjectStore("outbox", { keyPath: ["scopeKey", "opId"] });
        store.createIndex("byScope", "scopeKey", { unique: false });
      }
      if (!db.objectStoreNames.contains("remote_tail")) {
        const store = db.createObjectStore("remote_tail", { keyPath: ["scopeKey", "lsn"] });
        store.createIndex("byScope", "scopeKey", { unique: false });
      }
      if (!db.objectStoreNames.contains("recovery_branches")) {
        const store = db.createObjectStore("recovery_branches", {
          keyPath: ["scopeKey", "branchId"],
        });
        store.createIndex("byScope", "scopeKey", { unique: false });
      }
    };
    req.onerror = () => reject(new JournalError("IoFailed", "failed to open IndexedDB"));
    req.onsuccess = () => resolve(req.result);
  });
}

function idbReq(request) {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => {
      if (request.error && request.error.name === "QuotaExceededError") {
        reject(new JournalError("QuotaExhausted", "IndexedDB quota exhausted"));
      } else {
        reject(new JournalError("IoFailed", request.error?.message || "IndexedDB request failed"));
      }
    };
  });
}

function idbTxDone(tx) {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve();
    tx.onabort = () => {
      if (tx.error && tx.error.name === "QuotaExceededError") {
        reject(new JournalError("QuotaExhausted", "IndexedDB quota exhausted"));
      } else {
        reject(new JournalError("IoFailed", tx.error?.message || "IndexedDB transaction aborted"));
      }
    };
    tx.onerror = () => {
      if (tx.error && tx.error.name === "QuotaExceededError") {
        reject(new JournalError("QuotaExhausted", "IndexedDB quota exhausted"));
      } else {
        reject(new JournalError("IoFailed", tx.error?.message || "IndexedDB transaction failed"));
      }
    };
  });
}

async function getOpfsDir(dirName = OPFS_DIR_NAME) {
  const root = await navigator.storage.getDirectory();
  return root.getDirectoryHandle(dirName, { create: true });
}

async function opfsWriteImmutableVerified(dir, fileName, bytes) {
  const expectedSha = await sha256Hex(bytes);
  let fileHandle;
  try {
    fileHandle = await dir.getFileHandle(fileName, { create: true });
  } catch (err) {
    if (err && err.name === "QuotaExceededError") {
      throw new JournalError("QuotaExhausted", "OPFS quota exhausted");
    }
    throw new JournalError("IoFailed", err?.message || "OPFS create file failed");
  }

  let syncHandle = null;
  try {
    syncHandle = await fileHandle.createSyncAccessHandle();
    syncHandle.truncate(0);
    const written = syncHandle.write(bytes, { at: 0 });
    syncHandle.flush();
    const size = syncHandle.getSize();
    const readback = new Uint8Array(size);
    syncHandle.read(readback, { at: 0 });
    if (written !== bytes.byteLength || size !== bytes.byteLength) {
      throw new JournalError("CorruptStorage", "OPFS read-back length mismatch");
    }
    const actualSha = await sha256Hex(readback);
    if (actualSha !== expectedSha) {
      throw new JournalError("CorruptStorage", "OPFS read-back SHA-256 mismatch");
    }
    return { path: fileName, sha256: expectedSha, byteLen: bytes.byteLength };
  } catch (err) {
    if (syncHandle) {
      try {
        syncHandle.close();
      } catch {
        // ignore
      }
      syncHandle = null;
    }
    try {
      await dir.removeEntry(fileName);
    } catch {
      // ignore
    }
    if (err instanceof JournalError) throw err;
    if (err && err.name === "QuotaExceededError") {
      throw new JournalError("QuotaExhausted", "OPFS quota exhausted");
    }
    throw new JournalError("IoFailed", err?.message || "OPFS write failed");
  } finally {
    if (syncHandle) {
      syncHandle.close();
    }
  }
}

async function opfsReadVerified(dir, objRef) {
  let fileHandle;
  try {
    fileHandle = await dir.getFileHandle(objRef.path, { create: false });
  } catch {
    throw new JournalError("CorruptStorage", `missing OPFS object ${objRef.path}`);
  }
  let syncHandle = null;
  try {
    syncHandle = await fileHandle.createSyncAccessHandle();
    const size = syncHandle.getSize();
    if (size !== objRef.byteLen) {
      throw new JournalError("CorruptStorage", "OPFS byte length mismatch");
    }
    const bytes = new Uint8Array(size);
    syncHandle.read(bytes, { at: 0 });
    const actualSha = await sha256Hex(bytes);
    if (actualSha !== objRef.sha256) {
      throw new JournalError("CorruptStorage", "OPFS SHA-256 digest mismatch");
    }
    return bytes;
  } finally {
    if (syncHandle) {
      syncHandle.close();
    }
  }
}

async function opfsDeleteQuiet(dir, fileName) {
  try {
    await dir.removeEntry(fileName);
  } catch {
    // already removed
  }
}

async function opfsListFiles(dir) {
  const names = [];
  for await (const [name] of dir.entries()) {
    names.push(name);
  }
  return names;
}

/**
 * Persistent browser IndexedDB + OPFS encrypted offline journal.
 */
export class BrowserIndexedDbOpfsJournal {
  constructor(db, opfsDir, cryptoKey, options = {}) {
    this.db = db;
    this.opfsDir = opfsDir;
    this.cryptoKey = cryptoKey;
    this.dbName = options.dbName || DB_NAME;
    this.opfsDirName = options.opfsDirName || OPFS_DIR_NAME;
    this.activeLeases = new Map(); // scopeKey -> { leaseId, leaseFence, releaseLock }
    this.gcLockName = `maktab.collab.gc:${this.dbName}`;
    this.failNextIdbCommit = false;
  }

  static async open(rawKeyBytes32, options = {}) {
    if (!(rawKeyBytes32 instanceof Uint8Array) || rawKeyBytes32.byteLength !== 32) {
      throw new JournalError("CryptoFailed", "journal key must be 32 bytes");
    }
    const cryptoKey = await crypto.subtle.importKey(
      "raw",
      rawKeyBytes32,
      { name: "AES-GCM" },
      false,
      ["encrypt", "decrypt"]
    );
    const dbName = options.dbName || DB_NAME;
    const opfsDirName = options.opfsDirName || OPFS_DIR_NAME;
    const [db, opfsDir] = await Promise.all([openDatabase(dbName), getOpfsDir(opfsDirName)]);
    return new BrowserIndexedDbOpfsJournal(db, opfsDir, cryptoKey, { dbName, opfsDirName });
  }

  close() {
    for (const lease of this.activeLeases.values()) {
      lease.releaseLock();
    }
    this.activeLeases.clear();
    this.db.close();
  }

  _allocFileName(tag) {
    const rand = toHex(crypto.getRandomValues(new Uint8Array(12)));
    return `${tag}-${Date.now()}-${rand}.mks1`;
  }

  _verifyFencedInTx(doc, scopeKey) {
    if (doc && doc.revoked) {
      throw new JournalError("Revoked", "document access revoked");
    }
    const mine = this.activeLeases.get(scopeKey);
    if (!mine) {
      throw new JournalError("LeaseConflict", "writer lease not held");
    }
    if (doc && (doc.writerLease !== mine.leaseId || doc.leaseFence !== mine.leaseFence)) {
      throw new JournalError("LeaseConflict", "writer lease fenced out");
    }
  }

  async _withWriteGcGuard(fn) {
    return navigator.locks.request(this.gcLockName, { mode: "shared" }, fn);
  }

  /**
   * Acquire an exclusive cross-worker writer lease backed by `navigator.locks` (`ifAvailable`)
   * plus a bumped `leaseFence` persisted in IndexedDB.
   *
   * If a prior worker crashed or was terminated via `worker.terminate()`, the browser
   * automatically released its Web Lock, so the next worker acquires the lock immediately
   * and fences out any stale transactions with `leaseFence + 1`.
   */
  async acquireWriterLease(scope, leaseId) {
    const scopeKey = scopeKeyOf(scope);
    const existingMine = this.activeLeases.get(scopeKey);
    if (existingMine) {
      if (existingMine.leaseId === leaseId) {
        return existingMine.leaseFence;
      }
      throw new JournalError("LeaseConflict", "another lease already held in this worker");
    }

    const lockName = `maktab.collab.writer:${this.dbName}:${scopeKey}`;
    let releaseLock = null;
    const acquired = await new Promise((resolve) => {
      navigator.locks
        .request(lockName, { mode: "exclusive", ifAvailable: true }, (lock) => {
          if (!lock) {
            resolve(false);
            return;
          }
          return new Promise((holdResolve) => {
            releaseLock = holdResolve;
            resolve(true);
          });
        })
        .catch(() => resolve(false));
    });

    if (!acquired || !releaseLock) {
      throw new JournalError("LeaseConflict", "another active worker holds the writer lease");
    }

    try {
      const tx = this.db.transaction(["docs"], "readwrite");
      const store = tx.objectStore("docs");
      const existing = await idbReq(store.get(scopeKey));
      if (existing && existing.revoked) {
        tx.abort();
        throw new JournalError("Revoked", "document access revoked");
      }
      const nextFence = ((existing && existing.leaseFence) || 0) + 1;
      const updated = existing
        ? {
            ...existing,
            writerLease: leaseId,
            leaseFence: nextFence,
            leaseUntilMs: Date.now() + LEASE_TTL_MS,
          }
        : {
            scopeKey,
            scope,
            epoch: 1,
            committedLsn: 0,
            peer: 2,
            peerCounter: 0,
            maxEngineClock: 0,
            writerLease: leaseId,
            leaseFence: nextFence,
            leaseUntilMs: Date.now() + LEASE_TTL_MS,
            checkpointEpoch: null,
            checkpointLsn: null,
            checkpointRef: null,
            pendingRef: null,
            revoked: false,
          };
      store.put(updated);
      await idbTxDone(tx);
      this.activeLeases.set(scopeKey, { leaseId, leaseFence: nextFence, releaseLock });
      return nextFence;
    } catch (err) {
      releaseLock();
      throw err;
    }
  }

  async releaseWriterLease(scope, leaseId) {
    const scopeKey = scopeKeyOf(scope);
    const mine = this.activeLeases.get(scopeKey);
    if (!mine || mine.leaseId !== leaseId) {
      return;
    }
    try {
      const tx = this.db.transaction(["docs"], "readwrite");
      const store = tx.objectStore("docs");
      const existing = await idbReq(store.get(scopeKey));
      if (existing && existing.writerLease === leaseId && existing.leaseFence === mine.leaseFence) {
        existing.writerLease = null;
        existing.leaseUntilMs = null;
        store.put(existing);
      }
      await idbTxDone(tx);
    } finally {
      mine.releaseLock();
      this.activeLeases.delete(scopeKey);
    }
  }

  async appendOutboxAtomic(scope, entry, peerCounter, maxEngineClock) {
    const scopeKey = scopeKeyOf(scope);
    return this._withWriteGcGuard(async () => {
      const plain = new TextEncoder().encode(JSON.stringify(entry));
      const sealed = await sealBlob(
        this.cryptoKey,
        scope,
        entry.epoch,
        "outbox",
        entry.localSeq,
        plain
      );
      const objRef = await opfsWriteImmutableVerified(
        this.opfsDir,
        this._allocFileName("outbox"),
        sealed
      );

      if (this.failNextIdbCommit) {
        this.failNextIdbCommit = false;
        throw new JournalError("IoFailed", "injected IndexedDB commit failure");
      }

      const tx = this.db.transaction(["docs", "outbox"], "readwrite");
      const docs = tx.objectStore("docs");
      const outbox = tx.objectStore("outbox");
      const doc = await idbReq(docs.get(scopeKey));
      this._verifyFencedInTx(doc, scopeKey);

      doc.peer = entry.peer;
      doc.peerCounter = Math.max(doc.peerCounter || 0, peerCounter);
      doc.maxEngineClock = Math.max(doc.maxEngineClock || 0, maxEngineClock);
      docs.put(doc);
      outbox.put({
        scopeKey,
        opId: entry.opId,
        epoch: entry.epoch,
        localSeq: entry.localSeq,
        objRef,
      });
      await idbTxDone(tx);
      return objRef;
    });
  }

  async saveCommittedCheckpointAtomic(scope, atLsn, checkpoint) {
    const scopeKey = scopeKeyOf(scope);
    return this._withWriteGcGuard(async () => {
      const baseCp = { ...checkpoint, pending: null };
      const cpPlain = new TextEncoder().encode(JSON.stringify(baseCp));
      const cpSealed = await sealBlob(
        this.cryptoKey,
        scope,
        checkpoint.epoch,
        "checkpoint",
        atLsn,
        cpPlain
      );
      const cpRef = await opfsWriteImmutableVerified(
        this.opfsDir,
        this._allocFileName("checkpoint"),
        cpSealed
      );

      let pendRef = null;
      if (checkpoint.pending) {
        const pendBytes = new TextEncoder().encode(checkpoint.pending);
        const pSealed = await sealBlob(
          this.cryptoKey,
          scope,
          checkpoint.epoch,
          "pending",
          atLsn,
          pendBytes
        );
        pendRef = await opfsWriteImmutableVerified(
          this.opfsDir,
          this._allocFileName("pending"),
          pSealed
        );
      }

      if (this.failNextIdbCommit) {
        this.failNextIdbCommit = false;
        throw new JournalError("IoFailed", "injected IndexedDB commit failure");
      }

      const tx = this.db.transaction(["docs", "remote_tail"], "readwrite");
      const docs = tx.objectStore("docs");
      const tail = tx.objectStore("remote_tail");
      const doc = await idbReq(docs.get(scopeKey));
      this._verifyFencedInTx(doc, scopeKey);

      const oldFiles = [];
      if (doc.checkpointRef) oldFiles.push(doc.checkpointRef.path);
      if (doc.pendingRef) oldFiles.push(doc.pendingRef.path);

      doc.epoch = checkpoint.epoch;
      doc.committedLsn = Math.max(doc.committedLsn || 0, atLsn);
      doc.checkpointEpoch = checkpoint.epoch;
      doc.checkpointLsn = atLsn;
      doc.checkpointRef = cpRef;
      doc.pendingRef = pendRef;
      docs.put(doc);

      const tailRows = await idbReq(tail.index("byScope").getAll(scopeKey));
      for (const row of tailRows) {
        if (row.lsn <= atLsn) {
          oldFiles.push(row.objRef.path);
          tail.delete([scopeKey, row.lsn]);
        }
      }

      await idbTxDone(tx);
      for (const path of oldFiles) {
        await opfsDeleteQuiet(this.opfsDir, path);
      }
      return cpRef;
    });
  }

  async commitEpochResetAtomic(scope, branch, newEpoch, newFloorLsn, newPeer, newCheckpoint) {
    const scopeKey = scopeKeyOf(scope);
    return this._withWriteGcGuard(async () => {
      const branchPlain = new TextEncoder().encode(JSON.stringify(branch));
      const branchSealed = await sealBlob(
        this.cryptoKey,
        scope,
        branch.oldEpoch,
        "recovery",
        branch.createdAtMs,
        branchPlain
      );
      const branchRef = await opfsWriteImmutableVerified(
        this.opfsDir,
        this._allocFileName("recovery"),
        branchSealed
      );

      const baseCp = { ...newCheckpoint, pending: null };
      const cpPlain = new TextEncoder().encode(JSON.stringify(baseCp));
      const cpSealed = await sealBlob(
        this.cryptoKey,
        scope,
        newEpoch,
        "checkpoint",
        newFloorLsn,
        cpPlain
      );
      const cpRef = await opfsWriteImmutableVerified(
        this.opfsDir,
        this._allocFileName("checkpoint"),
        cpSealed
      );

      if (this.failNextIdbCommit) {
        this.failNextIdbCommit = false;
        throw new JournalError("IoFailed", "injected IndexedDB reset failure");
      }

      const tx = this.db.transaction(
        ["docs", "outbox", "remote_tail", "recovery_branches"],
        "readwrite"
      );
      const docs = tx.objectStore("docs");
      const outbox = tx.objectStore("outbox");
      const tail = tx.objectStore("remote_tail");
      const branches = tx.objectStore("recovery_branches");
      const doc = await idbReq(docs.get(scopeKey));
      this._verifyFencedInTx(doc, scopeKey);

      const oldFiles = [];
      if (doc.checkpointRef) oldFiles.push(doc.checkpointRef.path);
      if (doc.pendingRef) oldFiles.push(doc.pendingRef.path);

      branches.put({
        scopeKey,
        branchId: branch.branchId,
        oldEpoch: branch.oldEpoch,
        createdAtMs: branch.createdAtMs,
        objRef: branchRef,
      });

      const outRows = await idbReq(outbox.index("byScope").getAll(scopeKey));
      for (const row of outRows) {
        if (row.epoch <= branch.oldEpoch) {
          oldFiles.push(row.objRef.path);
          outbox.delete([scopeKey, row.opId]);
        }
      }
      const tailRows = await idbReq(tail.index("byScope").getAll(scopeKey));
      for (const row of tailRows) {
        oldFiles.push(row.objRef.path);
        tail.delete([scopeKey, row.lsn]);
      }

      doc.epoch = newEpoch;
      doc.committedLsn = newFloorLsn;
      doc.peer = newPeer;
      doc.peerCounter = 0;
      doc.maxEngineClock = 0;
      doc.checkpointEpoch = newEpoch;
      doc.checkpointLsn = newFloorLsn;
      doc.checkpointRef = cpRef;
      doc.pendingRef = null;
      docs.put(doc);

      await idbTxDone(tx);
      for (const path of oldFiles) {
        await opfsDeleteQuiet(this.opfsDir, path);
      }
    });
  }

  async loadDoc(scope) {
    const scopeKey = scopeKeyOf(scope);
    const tx = this.db.transaction(["docs", "outbox", "remote_tail", "recovery_branches"], "readonly");
    const doc = await idbReq(tx.objectStore("docs").get(scopeKey));
    if (!doc) {
      await idbTxDone(tx);
      return null;
    }
    const outboxRows = await idbReq(tx.objectStore("outbox").index("byScope").getAll(scopeKey));
    const tailRows = await idbReq(tx.objectStore("remote_tail").index("byScope").getAll(scopeKey));
    const branchRows = await idbReq(
      tx.objectStore("recovery_branches").index("byScope").getAll(scopeKey)
    );
    await idbTxDone(tx);

    let committedCheckpoint = null;
    if (doc.checkpointRef) {
      const sealed = await opfsReadVerified(this.opfsDir, doc.checkpointRef);
      const plain = await openBlob(
        this.cryptoKey,
        scope,
        doc.checkpointEpoch,
        "checkpoint",
        doc.checkpointLsn,
        sealed
      );
      committedCheckpoint = JSON.parse(new TextDecoder().decode(plain));
      if (doc.pendingRef) {
        const pSealed = await opfsReadVerified(this.opfsDir, doc.pendingRef);
        const pPlain = await openBlob(
          this.cryptoKey,
          scope,
          doc.checkpointEpoch,
          "pending",
          doc.checkpointLsn,
          pSealed
        );
        committedCheckpoint.pending = new TextDecoder().decode(pPlain);
      }
    }

    outboxRows.sort((a, b) => a.epoch - b.epoch || a.localSeq - b.localSeq);
    const outbox = [];
    for (const row of outboxRows) {
      const sealed = await opfsReadVerified(this.opfsDir, row.objRef);
      const plain = await openBlob(
        this.cryptoKey,
        scope,
        row.epoch,
        "outbox",
        row.localSeq,
        sealed
      );
      outbox.push(JSON.parse(new TextDecoder().decode(plain)));
    }

    tailRows.sort((a, b) => a.lsn - b.lsn);
    const remoteTail = [];
    for (const row of tailRows) {
      const sealed = await opfsReadVerified(this.opfsDir, row.objRef);
      const plain = await openBlob(this.cryptoKey, scope, row.epoch, "remote", row.lsn, sealed);
      remoteTail.push(JSON.parse(new TextDecoder().decode(plain)));
    }

    branchRows.sort((a, b) => a.createdAtMs - b.createdAtMs);
    const recoveryBranches = [];
    for (const row of branchRows) {
      const sealed = await opfsReadVerified(this.opfsDir, row.objRef);
      const plain = await openBlob(
        this.cryptoKey,
        scope,
        row.oldEpoch,
        "recovery",
        row.createdAtMs,
        sealed
      );
      recoveryBranches.push(JSON.parse(new TextDecoder().decode(plain)));
    }

    return {
      scope: doc.scope,
      epoch: doc.epoch,
      committedLsn: doc.committedLsn,
      peer: doc.peer,
      peerCounter: doc.peerCounter,
      maxEngineClock: doc.maxEngineClock,
      writerLease: doc.writerLease,
      leaseFence: doc.leaseFence,
      committedCheckpoint,
      outbox,
      remoteTail,
      recoveryBranches,
      revoked: doc.revoked,
    };
  }

  /**
   * Reclaim unreferenced OPFS objects under an exclusive GC lock so no concurrent worker's
   * in-flight OPFS write can ever be deleted, comparing against the REAL persisted
   * IndexedDB catalog across all documents.
   */
  async recoverUnreferencedOpfs() {
    return navigator.locks.request(this.gcLockName, { mode: "exclusive" }, async () => {
      const tx = this.db.transaction(
        ["docs", "outbox", "remote_tail", "recovery_branches"],
        "readonly"
      );
      const [docs, outbox, tail, branches] = await Promise.all([
        idbReq(tx.objectStore("docs").getAll()),
        idbReq(tx.objectStore("outbox").getAll()),
        idbReq(tx.objectStore("remote_tail").getAll()),
        idbReq(tx.objectStore("recovery_branches").getAll()),
      ]);
      await idbTxDone(tx);

      const referenced = new Set();
      for (const d of docs) {
        if (d.checkpointRef) referenced.add(d.checkpointRef.path);
        if (d.pendingRef) referenced.add(d.pendingRef.path);
      }
      for (const o of outbox) referenced.add(o.objRef.path);
      for (const t of tail) referenced.add(t.objRef.path);
      for (const b of branches) referenced.add(b.objRef.path);

      const allFiles = await opfsListFiles(this.opfsDir);
      let removed = 0;
      for (const name of allFiles) {
        if (!referenced.has(name)) {
          await opfsDeleteQuiet(this.opfsDir, name);
          removed += 1;
        }
      }
      return { removed, kept: allFiles.length - removed };
    });
  }
}
