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
const DB_VERSION = 3;
const OPFS_DIR_NAME = "maktab-collab-opfs";
const LEASE_TTL_MS = 15_000;
const ENVELOPE_MAGIC = new Uint8Array([0x4d, 0x4b, 0x53, 0x57]); // "MKSW"

export const JOURNAL_UNAVAILABLE_MESSAGES = Object.freeze({
  en: "Offline changes cannot be saved in this browser window. Keep this tab open or switch to a standard window.",
  ar: "لا يمكن حفظ التعديلات دون اتصال في نافذة المتصفح هذه. أبقِ علامة التبويب مفتوحة أو استخدم نافذة عادية.",
});

export const JOURNAL_SESSION_ONLY_MESSAGES = Object.freeze({
  en: "Saved in this browser session only · Keep this window open until synced.",
  ar: "محفوظ في جلسة المتصفح هذه فقط · أبقِ هذه النافذة مفتوحة حتى تكتمل المزامنة.",
});

export class JournalError extends Error {
  constructor(code, message, localized = null) {
    super(message || code);
    this.name = "JournalError";
    this.code = code;
    if (localized) {
      this.localized = localized;
    }
  }
}

// Snapshot before the first await. Reject lossy conversions before staging
// blobs or comparing a retry with authenticated content.
function journalPayload(value, ancestors = new Set()) {
  const invalid = () => {
    throw new JournalError("InvalidPayload", "Journal payload requires lossless JSON values or Uint8Array bytes");
  };
  if (value === null || typeof value === "string" || typeof value === "boolean") return value;
  if (typeof value === "number" && Number.isFinite(value) && !Object.is(value, -0)) return value;
  if (typeof value !== "object" || ancestors.has(value)) invalid();
  if (value instanceof Uint8Array) {
    if (Reflect.ownKeys(value).length !== value.length) invalid();
    return Array.from(value);
  }
  const array = Array.isArray(value);
  const proto = Object.getPrototypeOf(value);
  if (!array && proto !== Object.prototype && proto !== null) invalid();
  const keys = Object.keys(value);
  if (Reflect.ownKeys(value).length !== keys.length + Number(array)) invalid();
  if (array && (keys.length !== value.length || keys.some((key, i) => key !== String(i)))) invalid();
  ancestors.add(value);
  const items = keys.map(key => journalPayload(value[key], ancestors));
  ancestors.delete(value);
  return array ? items : Object.fromEntries(keys.map((key, i) => [key, items[i]]));
}

// Metadata participates in keys, comparisons and arithmetic. Do not coerce
// byte arrays (or numeric strings) into counters or identifiers.
function checkMetadata(numbers, ids = []) {
  if (numbers.some(n => !Number.isSafeInteger(n) || n < 0) ||
      ids.some(id => typeof id !== "string" || !id.length)) {
    throw new JournalError("InvalidPayload", "Invalid journal counter or identifier");
  }
}

function writeScope(scope) {
  const copy = journalPayload(scope);
  checkMetadata([], [copy.accountId, copy.region, copy.docId]);
  return copy;
}

function checkEntry(entry) {
  checkMetadata([entry.epoch, entry.peer, entry.localSeq, entry.peerCounter], [entry.opId]);
}

// Compare the JSON that would actually be persisted, independent of object key order.
function canonicalEntry(entry) {
  return JSON.stringify(entry, (_, value) =>
    value && typeof value === "object" && !Array.isArray(value)
      ? Object.fromEntries(Object.keys(value).sort().map(key => [key, value[key]]))
      : value
  );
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
    if (typeof indexedDB === "undefined") {
      reject(
        new JournalError(
          "StorageUnavailable",
          "IndexedDB is unavailable in this browser window",
          JOURNAL_UNAVAILABLE_MESSAGES
        )
      );
      return;
    }
    let req;
    try {
      req = indexedDB.open(dbName, DB_VERSION);
    } catch (err) {
      reject(
        new JournalError(
          "StorageUnavailable",
          err?.message || "IndexedDB open blocked in this browser window",
          JOURNAL_UNAVAILABLE_MESSAGES
        )
      );
      return;
    }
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
      if (!db.objectStoreNames.contains("blobs")) {
        db.createObjectStore("blobs", { keyPath: "path" });
      }
      if (!db.objectStoreNames.contains("recovery_reapplies")) {
        const store = db.createObjectStore("recovery_reapplies", {
          keyPath: ["scopeKey", "branchId", "intentIndex"],
        });
        store.createIndex("byBranch", ["scopeKey", "branchId"], { unique: false });
        store.createIndex("byScope", "scopeKey", { unique: false });
      }
    };
    req.onerror = () => {
      const name = req.error?.name || "";
      if (name === "SecurityError" || name === "InvalidStateError" || name === "NotAllowedError") {
        reject(
          new JournalError(
            "StorageUnavailable",
            req.error?.message || "IndexedDB blocked in this browser window",
            JOURNAL_UNAVAILABLE_MESSAGES
          )
        );
      } else {
        reject(new JournalError("IoFailed", req.error?.message || "failed to open IndexedDB"));
      }
    };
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

async function probeOpfsSyncSupport(dirName = OPFS_DIR_NAME) {
  if (!navigator.storage || typeof navigator.storage.getDirectory !== "function") {
    return null;
  }
  let dir;
  try {
    const root = await navigator.storage.getDirectory();
    dir = await root.getDirectoryHandle(dirName, { create: true });
  } catch (err) {
    if (err && (err.name === "NotSupportedError" || err.name === "SecurityError" || err.name === "UnknownError")) {
      return null;
    }
    throw err;
  }
  const probeName = `.probe-${toHex(crypto.getRandomValues(new Uint8Array(8)))}`;
  let syncHandle = null;
  try {
    const fh = await dir.getFileHandle(probeName, { create: true });
    if (typeof fh.createSyncAccessHandle !== "function") {
      await opfsDeleteQuiet(dir, probeName);
      return null;
    }
    syncHandle = await fh.createSyncAccessHandle();
    const sample = new Uint8Array([0x4d, 0x4b]);
    syncHandle.truncate(0);
    syncHandle.write(sample, { at: 0 });
    syncHandle.flush();
    const out = new Uint8Array(syncHandle.getSize());
    syncHandle.read(out, { at: 0 });
    syncHandle.close();
    syncHandle = null;
    await opfsDeleteQuiet(dir, probeName);
    if (out.byteLength !== 2 || out[0] !== 0x4d || out[1] !== 0x4b) {
      return null;
    }
    return dir;
  } catch (err) {
    if (syncHandle) {
      try {
        syncHandle.close();
      } catch {
        // ignore
      }
    }
    await opfsDeleteQuiet(dir, probeName);
    if (err && (err.name === "NotSupportedError" || err.name === "SecurityError" || err.name === "UnknownError")) {
      return null;
    }
    throw err;
  }
}

async function idbBlobWriteImmutableVerified(db, fileName, bytes) {
  const expectedSha = await sha256Hex(bytes);
  const tx = db.transaction(["blobs"], "readwrite");
  const txDone = idbTxDone(tx);
  txDone.catch(() => {});
  const store = tx.objectStore("blobs");
  store.put({ path: fileName, bytes: bytes.slice() });
  await txDone;

  // Read back in a separate readonly transaction and verify length + SHA-256 before referencing.
  const verifyTx = db.transaction(["blobs"], "readonly");
  const verifyDone = idbTxDone(verifyTx);
  verifyDone.catch(() => {});
  const row = await idbReq(verifyTx.objectStore("blobs").get(fileName));
  await verifyDone;
  if (!row || !(row.bytes instanceof Uint8Array) || row.bytes.byteLength !== bytes.byteLength) {
    await idbBlobDeleteQuiet(db, fileName);
    throw new JournalError("CorruptStorage", "IndexedDB blob read-back length mismatch");
  }
  const actualSha = await sha256Hex(row.bytes);
  if (actualSha !== expectedSha) {
    await idbBlobDeleteQuiet(db, fileName);
    throw new JournalError("CorruptStorage", "IndexedDB blob read-back SHA-256 mismatch");
  }
  return {
    path: fileName,
    sha256: expectedSha,
    byteLen: bytes.byteLength,
    backend: "indexeddb-blobs",
  };
}

async function idbBlobReadVerified(db, objRef) {
  const tx = db.transaction(["blobs"], "readonly");
  const txDone = idbTxDone(tx);
  txDone.catch(() => {});
  const row = await idbReq(tx.objectStore("blobs").get(objRef.path));
  await txDone;
  if (!row || !(row.bytes instanceof Uint8Array)) {
    throw new JournalError("CorruptStorage", `missing IndexedDB blob ${objRef.path}`);
  }
  if (row.bytes.byteLength !== objRef.byteLen) {
    throw new JournalError("CorruptStorage", "IndexedDB blob byte length mismatch");
  }
  const actualSha = await sha256Hex(row.bytes);
  if (actualSha !== objRef.sha256) {
    throw new JournalError("CorruptStorage", "IndexedDB blob SHA-256 digest mismatch");
  }
  return row.bytes;
}

async function idbBlobDeleteQuiet(db, fileName) {
  try {
    const tx = db.transaction(["blobs"], "readwrite");
    const txDone = idbTxDone(tx);
    txDone.catch(() => {});
    tx.objectStore("blobs").delete(fileName);
    await txDone;
  } catch {
    // already removed
  }
}

async function idbBlobListFiles(db) {
  const tx = db.transaction(["blobs"], "readonly");
  const txDone = idbTxDone(tx);
  txDone.catch(() => {});
  const keys = await idbReq(tx.objectStore("blobs").getAllKeys());
  await txDone;
  return keys.map(String);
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
    return {
      path: fileName,
      sha256: expectedSha,
      byteLen: bytes.byteLength,
      backend: "opfs",
    };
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
    this.storageBackend = options.storageBackend || (opfsDir ? "opfs" : "indexeddb-blobs");
    this.storagePersisted = Boolean(options.storagePersisted);
    this.cryptoKey = cryptoKey;
    this.dbName = options.dbName || DB_NAME;
    this.opfsDirName = options.opfsDirName || OPFS_DIR_NAME;
    this.activeLeases = new Map(); // scopeKey -> { leaseId, leaseFence, releaseLock }
    this.docMutationQueues = new Map(); // scopeKey -> Promise chain serializing per-doc writes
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
    const [db, opfsDir, persisted] = await Promise.all([
      openDatabase(dbName),
      probeOpfsSyncSupport(opfsDirName),
      navigator.storage && typeof navigator.storage.persisted === "function"
        ? navigator.storage.persisted().catch(() => false)
        : Promise.resolve(false),
    ]);
    let storageBackend = opfsDir ? "opfs" : "indexeddb-blobs";
    if (options.forceBackend === "indexeddb-blobs") {
      storageBackend = "indexeddb-blobs";
    } else if (options.forceBackend === "opfs") {
      if (!opfsDir) {
        db.close();
        throw new JournalError(
          "StorageUnavailable",
          "OPFS sync access handle unavailable in this browser window",
          JOURNAL_UNAVAILABLE_MESSAGES
        );
      }
      storageBackend = "opfs";
    }
    // Browsers do not expose a reliable private-window flag; base persistence claims strictly
    // on what can be verified (`navigator.storage.persisted()` AND disk-backed OPFS).
    const storagePersisted = Boolean(persisted && storageBackend === "opfs");
    return new BrowserIndexedDbOpfsJournal(db, opfsDir, cryptoKey, {
      dbName,
      opfsDirName,
      storageBackend,
      storagePersisted,
    });
  }

  localSaveStatus() {
    if (this.storagePersisted) {
      return {
        code: "SavedOnDevice",
        en: "Saved on device",
        ar: "حُفظ على الجهاز",
      };
    }
    return {
      code: "SavedInSessionOnly",
      en: JOURNAL_SESSION_ONLY_MESSAGES.en,
      ar: JOURNAL_SESSION_ONLY_MESSAGES.ar,
    };
  }

  async _writeBlob(fileName, bytes) {
    if (this.storageBackend === "opfs" && this.opfsDir) {
      return opfsWriteImmutableVerified(this.opfsDir, fileName, bytes);
    }
    return idbBlobWriteImmutableVerified(this.db, fileName, bytes);
  }

  async _readBlobWithDiscovery(objRef) {
    if (objRef.backend === "indexeddb-blobs") {
      return { bytes: await idbBlobReadVerified(this.db, objRef), discoveredBackend: null };
    }
    if (objRef.backend === "opfs") {
      if (!this.opfsDir) {
        throw new JournalError(
          "StorageUnavailable",
          `blob ${objRef.path} requires OPFS which is unavailable in this browser window`,
          JOURNAL_UNAVAILABLE_MESSAGES
        );
      }
      return { bytes: await opfsReadVerified(this.opfsDir, objRef), discoveredBackend: null };
    }
    // B3: Legacy v1 metadata row with no `backend` tag — probe BOTH backends, verify exact
    // length + SHA-256, and report the discovered backend so `loadDoc` persists it back!
    if (this.opfsDir) {
      try {
        const bytes = await opfsReadVerified(this.opfsDir, objRef);
        return { bytes, discoveredBackend: "opfs" };
      } catch {
        // Not found or mismatched in OPFS; fall through to IndexedDB blobs store.
      }
    }
    if (this.db.objectStoreNames.contains("blobs")) {
      try {
        const bytes = await idbBlobReadVerified(this.db, objRef);
        return { bytes, discoveredBackend: "indexeddb-blobs" };
      } catch {
        // Not found in IndexedDB blobs either.
      }
    }
    throw new JournalError(
      "CorruptStorage",
      `legacy blob ${objRef.path} not found or failed digest verification in any storage backend`
    );
  }

  async _readBlob(objRef) {
    const { bytes } = await this._readBlobWithDiscovery(objRef);
    return bytes;
  }

  async _deleteBlobRefQuiet(objRef) {
    if (!objRef || !objRef.path) return;
    const backend = objRef.backend || (this.opfsDir ? "opfs" : "indexeddb-blobs");
    if (backend === "indexeddb-blobs") {
      return idbBlobDeleteQuiet(this.db, objRef.path);
    }
    if (this.opfsDir) {
      return opfsDeleteQuiet(this.opfsDir, objRef.path);
    }
  }

  async inspectRawBlobs() {
    const out = [];
    if (this.opfsDir) {
      for await (const [name] of this.opfsDir.entries()) {
        const fh = await this.opfsDir.getFileHandle(name);
        const sh = await fh.createSyncAccessHandle();
        try {
          const buf = new Uint8Array(sh.getSize());
          sh.read(buf, { at: 0 });
          out.push({
            name,
            backend: "opfs",
            text: new TextDecoder("utf-8", { fatal: false }).decode(buf),
            len: buf.byteLength,
          });
        } finally {
          sh.close();
        }
      }
    }
    if (this.db.objectStoreNames.contains("blobs")) {
      const tx = this.db.transaction(["blobs"], "readonly");
      const txDone = idbTxDone(tx);
      txDone.catch(() => {});
      const rows = await idbReq(tx.objectStore("blobs").getAll());
      await txDone;
      for (const row of rows) {
        out.push({
          name: row.path,
          backend: "indexeddb-blobs",
          text: new TextDecoder("utf-8", { fatal: false }).decode(row.bytes),
          len: row.bytes.byteLength,
        });
      }
    }
    return out;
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

  async _withDocMutationLock(scopeKey, fn) {
    const prev = this.docMutationQueues.get(scopeKey) || Promise.resolve();
    let releaseQueue;
    const next = new Promise((resolve) => {
      releaseQueue = resolve;
    });
    const tail = prev.then(() => next);
    this.docMutationQueues.set(scopeKey, tail);
    await prev;
    try {
      return await this._withWriteGcGuard(fn);
    } finally {
      releaseQueue();
      if (this.docMutationQueues.get(scopeKey) === tail) {
        this.docMutationQueues.delete(scopeKey);
      }
    }
  }

  /**
   * Acquire an exclusive cross-worker writer lease backed by `navigator.locks` (`ifAvailable`)
   * plus a bumped `leaseFence` persisted in IndexedDB.
   *
   * If a prior worker crashed or was terminated via `worker.terminate()`, the browser
   * automatically released its Web Lock, so the next worker acquires the lock immediately
   * and fences out any stale transactions with `leaseFence + 1`.
   */
  async acquireWriterLease(scope, leaseId, initialPeer = null) {
    scope = writeScope(scope);
    [leaseId, initialPeer] = journalPayload([leaseId, initialPeer]);
    checkMetadata(initialPeer === null ? [] : [initialPeer], [leaseId]);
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
      const txDone = idbTxDone(tx);
      txDone.catch(() => {});
      const store = tx.objectStore("docs");
      const existing = await idbReq(store.get(scopeKey));
      if (existing && existing.revoked) {
        tx.abort();
        throw new JournalError("Revoked", "document access revoked");
      }
      const nextFence = ((existing && existing.leaseFence) || 0) + 1;
      const hasInitialPeer = initialPeer !== null && initialPeer !== undefined;
      const updated = existing
        ? {
            ...existing,
            peer: !existing.peerInitialized && hasInitialPeer ? initialPeer : existing.peer,
            peerInitialized: Boolean(existing.peerInitialized || hasInitialPeer),
            writerLease: leaseId,
            leaseFence: nextFence,
            leaseUntilMs: Date.now() + LEASE_TTL_MS,
          }
        : {
            scopeKey,
            scope,
            epoch: 1,
            committedLsn: 0,
            peer: hasInitialPeer ? initialPeer : 2,
            peerInitialized: hasInitialPeer,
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
      await txDone;
      this.activeLeases.set(scopeKey, { leaseId, leaseFence: nextFence, releaseLock });
      return nextFence;
    } catch (err) {
      releaseLock();
      throw err;
    }
  }

  async releaseWriterLease(scope, leaseId) {
    scope = writeScope(scope);
    [leaseId] = journalPayload([leaseId]);
    checkMetadata([], [leaseId]);
    const scopeKey = scopeKeyOf(scope);
    const mine = this.activeLeases.get(scopeKey);
    if (!mine || mine.leaseId !== leaseId) {
      return;
    }
    try {
      const tx = this.db.transaction(["docs"], "readwrite");
      const txDone = idbTxDone(tx);
      txDone.catch(() => {});
      const store = tx.objectStore("docs");
      const existing = await idbReq(store.get(scopeKey));
      if (existing && existing.writerLease === leaseId && existing.leaseFence === mine.leaseFence) {
        existing.writerLease = null;
        existing.leaseUntilMs = null;
        store.put(existing);
      }
      await txDone;
    } finally {
      mine.releaseLock();
      this.activeLeases.delete(scopeKey);
    }
  }

  // The caller holds the document writer and shared GC locks. Decrypt outside
  // the write transaction because WebCrypto can outlive an IndexedDB transaction.
  async _checkOutboxRetry(scope, entry) {
    const tx = this.db.transaction(["outbox"], "readonly");
    const row = await idbReq(tx.objectStore("outbox").get([scopeKeyOf(scope), entry.opId]));
    if (!row) return null;
    const sealed = await this._readBlob(row.objRef);
    const plain = await openBlob(this.cryptoKey, scope, row.epoch, "outbox", row.localSeq, sealed);
    if (canonicalEntry(JSON.parse(new TextDecoder().decode(plain))) !== canonicalEntry(entry)) {
      throw new JournalError("DuplicateConflict", "operation ID already has different content");
    }
    return row.objRef;
  }

  async appendOutboxAtomic(scope, entry, peerCounter, maxEngineClock) {
    scope = writeScope(scope);
    [entry, peerCounter, maxEngineClock] = journalPayload([entry, peerCounter, maxEngineClock]);
    checkMetadata([peerCounter, maxEngineClock], [entry.opId]);
    const scopeKey = scopeKeyOf(scope);
    return this._withDocMutationLock(scopeKey, async () => {
      // B4: Check current epoch & peer before mutating. If an epoch reset already committed
      // (or peer changed on an initialized doc), NEVER overwrite the new epoch's peer/counters
      // or insert stale-epoch entries into live outbox — save the edit to recovery instead!
      const peekTx = this.db.transaction(["docs"], "readonly");
      const peekDone = idbTxDone(peekTx);
      peekDone.catch(() => {});
      const peekDoc = await idbReq(peekTx.objectStore("docs").get(scopeKey));
      await peekDone;
      this._verifyFencedInTx(peekDoc, scopeKey);

      const prior = await this._checkOutboxRetry(scope, entry);
      // A byte-identical legacy retry can lack peerCounter. Require the
      // full metadata for any new entry, including a recovery diversion.
      if (prior) return prior;
      checkEntry(entry);

      // D7: Use the explicit `peerInitialized` flag — NEVER infer it from `epoch > 1`, so a
      // brand-new browser joining an already-reset epoch-2+ document binds its assigned peer
      // on its first ordinary edit instead of diverting it to recovery!
      const peerInitialized = Boolean(
        peekDoc &&
          (peekDoc.peerInitialized === true ||
            (peekDoc.peerInitialized === undefined && (peekDoc.peerCounter || 0) > 0))
      );
      const isStaleAppend = Boolean(
        peekDoc &&
          (entry.epoch < peekDoc.epoch || (peerInitialized && entry.peer !== peekDoc.peer))
      );

      if (isStaleAppend) {
        const branchId = `stale-append-${entry.opId}-${toHex(
          crypto.getRandomValues(new Uint8Array(6))
        )}`;
        const createdAtMs = Date.now();
        const recoveryBranch = {
          branchId,
          oldEpoch: entry.epoch,
          newEpoch: peekDoc.epoch,
          createdAtMs,
          unsentOutbox: [entry],
        };
        const branchPlain = new TextEncoder().encode(JSON.stringify(recoveryBranch));
        const branchSealed = await sealBlob(
          this.cryptoKey,
          scope,
          entry.epoch,
          "recovery",
          createdAtMs,
          branchPlain
        );
        const branchRef = await this._writeBlob(this._allocFileName("recovery"), branchSealed);

        if (this.failNextIdbCommit) {
          this.failNextIdbCommit = false;
          throw new JournalError("IoFailed", "injected IndexedDB commit failure");
        }

        const tx = this.db.transaction(["docs", "recovery_branches"], "readwrite");
        const txDone = idbTxDone(tx);
        txDone.catch(() => {});
        const doc = await idbReq(tx.objectStore("docs").get(scopeKey));
        this._verifyFencedInTx(doc, scopeKey);
        tx.objectStore("recovery_branches").add({
          scopeKey,
          branchId,
          oldEpoch: entry.epoch,
          createdAtMs,
          objRef: branchRef,
        });
        await txDone;
        return { savedToRecovery: true, branchId, objRef: branchRef };
      }

      const plain = new TextEncoder().encode(JSON.stringify(entry));
      const sealed = await sealBlob(
        this.cryptoKey,
        scope,
        entry.epoch,
        "outbox",
        entry.localSeq,
        plain
      );
      const objRef = await this._writeBlob(this._allocFileName("outbox"), sealed);

      if (this.failNextIdbCommit) {
        this.failNextIdbCommit = false;
        throw new JournalError("IoFailed", "injected IndexedDB commit failure");
      }

      const tx = this.db.transaction(["docs", "outbox"], "readwrite");
      const txDone = idbTxDone(tx);
      txDone.catch(() => {});
      const docs = tx.objectStore("docs");
      const outbox = tx.objectStore("outbox");
      const doc = await idbReq(docs.get(scopeKey));
      this._verifyFencedInTx(doc, scopeKey);

      const txPeerInitialized = Boolean(
        doc.peerInitialized === true ||
          (doc.peerInitialized === undefined && (doc.peerCounter || 0) > 0)
      );
      if (entry.epoch !== doc.epoch || (txPeerInitialized && entry.peer !== doc.peer)) {
        tx.abort();
        throw new JournalError(
          "StaleEpoch",
          "document epoch or peer changed before outbox append committed"
        );
      }

      doc.peer = entry.peer;
      doc.peerInitialized = true;
      doc.peerCounter = Math.max(doc.peerCounter || 0, peerCounter);
      doc.maxEngineClock = Math.max(doc.maxEngineClock || 0, maxEngineClock);
      docs.put(doc);
      outbox.add({
        scopeKey,
        opId: entry.opId,
        epoch: entry.epoch,
        localSeq: entry.localSeq,
        objRef,
      });
      await txDone;
      return objRef;
    });
  }

  /**
   * B2: Atomically reapply selected recovery intents bound to `(branchId, intentIndex) -> opId`.
   * Re-running the same selection after a crash returns the stored opIds with zero new outbox
   * entries; an overlapping selection applies ONLY the previously unapplied indices.
   */
  async reapplyRecoverySelectionAtomic(
    scope,
    branchId,
    indexedEntries,
    peerCounter,
    maxEngineClock
  ) {
    scope = writeScope(scope);
    [branchId, indexedEntries, peerCounter, maxEngineClock] = journalPayload([branchId, indexedEntries, peerCounter, maxEngineClock]);
    checkMetadata([peerCounter, maxEngineClock], [branchId]);
    for (const { intentIndex, entry } of indexedEntries) {
      checkMetadata([intentIndex]);
      checkEntry(entry);
    }
    const scopeKey = scopeKeyOf(scope);
    return this._withDocMutationLock(scopeKey, async () => {
      const rtx = this.db.transaction(["docs", "recovery_reapplies"], "readonly");
      const rtxDone = idbTxDone(rtx);
      rtxDone.catch(() => {});
      const [peekDoc, existingRows] = await Promise.all([
        idbReq(rtx.objectStore("docs").get(scopeKey)),
        idbReq(rtx.objectStore("recovery_reapplies").index("byBranch").getAll([scopeKey, branchId])),
      ]);
      await rtxDone;
      this._verifyFencedInTx(peekDoc, scopeKey);

      const existingMap = new Map(existingRows.map((r) => [r.intentIndex, r.opId]));
      const byId = new Map();
      for (const { entry } of indexedEntries) {
        const prior = byId.get(entry.opId);
        if (prior && canonicalEntry(prior.entry) !== canonicalEntry(entry)) {
          throw new JournalError("DuplicateConflict", "conflicting operations in recovery selection");
        }
        if (!prior) byId.set(entry.opId, { entry, ref: await this._checkOutboxRetry(scope, entry) });
      }
      const seenInCall = new Set();
      const prepared = [];
      for (const item of indexedEntries) {
        if (seenInCall.has(item.intentIndex)) continue;
        seenInCall.add(item.intentIndex);
        if (existingMap.has(item.intentIndex)) {
          prepared.push({
            intentIndex: item.intentIndex,
            existingOpId: existingMap.get(item.intentIndex),
          });
        } else {
          const entry = item.entry;
          const known = byId.get(entry.opId);
          if (known.ref) {
            prepared.push({ intentIndex: item.intentIndex, entry, reuse: true });
            continue;
          }
          const plain = new TextEncoder().encode(JSON.stringify(entry));
          const sealed = await sealBlob(
            this.cryptoKey,
            scope,
            entry.epoch,
            "outbox",
            entry.localSeq,
            plain
          );
          const objRef = await this._writeBlob(this._allocFileName("outbox"), sealed);
          known.ref = objRef;
          prepared.push({ intentIndex: item.intentIndex, entry, objRef });
        }
      }

      if (this.failNextIdbCommit) {
        this.failNextIdbCommit = false;
        throw new JournalError("IoFailed", "injected IndexedDB reapply failure");
      }

      const tx = this.db.transaction(["docs", "outbox", "recovery_reapplies"], "readwrite");
      const txDone = idbTxDone(tx);
      txDone.catch(() => {});
      const docs = tx.objectStore("docs");
      const outbox = tx.objectStore("outbox");
      const reapplies = tx.objectStore("recovery_reapplies");
      const doc = await idbReq(docs.get(scopeKey));
      this._verifyFencedInTx(doc, scopeKey);

      const liveRows = await idbReq(reapplies.index("byBranch").getAll([scopeKey, branchId]));
      const liveMap = new Map(liveRows.map((r) => [r.intentIndex, r.opId]));

      const results = [];
      const unusedRefs = [];
      let appliedCount = 0;
      let reusedCount = 0;
      let maxCounter = doc.peerCounter || 0;
      const maxClock = doc.maxEngineClock || 0;

      for (const item of prepared) {
        const priorOpId = liveMap.get(item.intentIndex);
        if (priorOpId !== undefined) {
          if (item.objRef) unusedRefs.push(item.objRef);
          results.push({ intentIndex: item.intentIndex, opId: priorOpId, reused: true });
          reusedCount += 1;
          continue;
        }
        const entry = item.entry;
        const txPeerInitialized = Boolean(doc.peerInitialized || (doc.peerCounter || 0) > 0);
        if (entry.epoch < doc.epoch || (txPeerInitialized && entry.peer !== doc.peer)) {
          tx.abort();
          throw new JournalError(
            "StaleEpoch",
            "reapply entry epoch or peer does not match current document"
          );
        }
        doc.peer = entry.peer;
        doc.peerInitialized = true;
        maxCounter = Math.max(maxCounter, entry.peerCounter || 0);
        if (!item.reuse) {
          outbox.add({
            scopeKey,
            opId: entry.opId,
            epoch: entry.epoch,
            localSeq: entry.localSeq,
            objRef: item.objRef,
          });
        }
        reapplies.add({
          scopeKey,
          branchId,
          intentIndex: item.intentIndex,
          opId: entry.opId,
        });
        liveMap.set(item.intentIndex, entry.opId);
        results.push({ intentIndex: item.intentIndex, opId: entry.opId, reused: false });
        appliedCount += 1;
      }

      if (appliedCount > 0) {
        doc.peerCounter = Math.max(maxCounter, peerCounter || 0);
        doc.maxEngineClock = Math.max(maxClock, maxEngineClock || 0);
        docs.put(doc);
      }

      await txDone;
      for (const ref of unusedRefs) {
        await this._deleteBlobRefQuiet(ref);
      }
      return { results, appliedCount, reusedCount };
    });
  }

  async pruneOutboxEntry(scope, opId) {
    scope = writeScope(scope);
    [opId] = journalPayload([opId]);
    checkMetadata([], [opId]);
    const scopeKey = scopeKeyOf(scope);
    return this._withDocMutationLock(scopeKey, async () => {
      const tx = this.db.transaction(["docs", "outbox"], "readwrite");
      const txDone = idbTxDone(tx);
      txDone.catch(() => {});
      const doc = await idbReq(tx.objectStore("docs").get(scopeKey));
      this._verifyFencedInTx(doc, scopeKey);
      const outbox = tx.objectStore("outbox");
      const existing = await idbReq(outbox.get([scopeKey, opId]));
      if (existing) {
        outbox.delete([scopeKey, opId]);
      }
      await txDone;
      if (existing && existing.objRef) {
        await this._deleteBlobRefQuiet(existing.objRef);
      }
      return Boolean(existing);
    });
  }

  // Restoring a gap may encounter an intact suffix. Reuse its authenticated
  // object only when the operation, epoch, position and contents all match.
  async appendCommittedRemoteAtomic(scope, row) {
    scope = writeScope(scope);
    [row] = journalPayload([row]);
    checkMetadata([row.epoch, row.lsn]);
    const scopeKey = scopeKeyOf(scope);
    return this._withDocMutationLock(scopeKey, async () => {
      const peek = this.db.transaction(["docs", "remote_tail"], "readonly");
      const [doc, existing] = await Promise.all([
        idbReq(peek.objectStore("docs").get(scopeKey)),
        idbReq(peek.objectStore("remote_tail").get([scopeKey, row.lsn])),
      ]);
      this._verifyFencedInTx(doc, scopeKey);
      if (row.epoch !== doc.epoch || !Number.isSafeInteger(row.lsn) ||
          row.lsn <= (doc.checkpointLsn ?? 0) || row.lsn > doc.committedLsn + 1) {
        throw new JournalError("CorruptStorage", "invalid remote position");
      }
      if (existing) {
        const sealed = await this._readBlob(existing.objRef);
        const plain = await openBlob(this.cryptoKey, scope, row.epoch, "remote", row.lsn, sealed);
        if (existing.epoch !== row.epoch ||
            canonicalEntry(JSON.parse(new TextDecoder().decode(plain))) !== canonicalEntry(row)) {
          throw new JournalError("DuplicateConflict", "remote position already has different content");
        }
      }
      const objRef = existing?.objRef ?? await this._writeBlob(this._allocFileName("remote"),
        await sealBlob(this.cryptoKey, scope, row.epoch, "remote", row.lsn,
          new TextEncoder().encode(JSON.stringify(row))));
      const tx = this.db.transaction(["docs", "remote_tail"], "readwrite");
      const done = idbTxDone(tx);
      done.catch(() => {});
      const docs = tx.objectStore("docs");
      const tail = tx.objectStore("remote_tail");
      const current = await idbReq(docs.get(scopeKey));
      this._verifyFencedInTx(current, scopeKey);
      const prior = await idbReq(tail.get([scopeKey, row.lsn]));
      if (current.epoch !== row.epoch || current.committedLsn !== doc.committedLsn ||
          prior?.objRef.path !== existing?.objRef.path) {
        tx.abort();
        throw new JournalError("CorruptStorage", "remote position changed during replay");
      }
      if (!prior) tail.add({ scopeKey, epoch: row.epoch, lsn: row.lsn, objRef });
      current.committedLsn = Math.max(current.committedLsn, row.lsn);
      docs.put(current);
      await done;
    });
  }

  // Both checkpoint paths publish the same pair atomically. Use a distinct
  // authenticated kind for JSON sidecars so legacy UTF-8 strings remain readable.
  async _stageCheckpoint(scope, lsn, checkpoint) {
    const stage = async (kind, value) => {
      const bytes = new TextEncoder().encode(JSON.stringify(value));
      const sealed = await sealBlob(this.cryptoKey, scope, checkpoint.epoch, kind, lsn, bytes);
      return this._writeBlob(this._allocFileName(kind), sealed);
    };
    const cpRef = await stage("checkpoint", { ...checkpoint, pending: null });
    const pendRef = checkpoint.pending == null ? null :
      { ...await stage("pending-json", checkpoint.pending), encoding: "json" };
    return { cpRef, pendRef };
  }

  async saveCommittedCheckpointAtomic(scope, atLsn, checkpoint, assignedPeer = null) {
    scope = writeScope(scope);
    [atLsn, checkpoint, assignedPeer] = journalPayload([atLsn, checkpoint, assignedPeer]);
    checkMetadata([atLsn, checkpoint.epoch, ...(assignedPeer === null ? [] : [assignedPeer])]);
    const scopeKey = scopeKeyOf(scope);
    return this._withDocMutationLock(scopeKey, async () => {
      const { cpRef, pendRef } = await this._stageCheckpoint(scope, atLsn, checkpoint);

      if (this.failNextIdbCommit) {
        this.failNextIdbCommit = false;
        throw new JournalError("IoFailed", "injected IndexedDB commit failure");
      }

      const tx = this.db.transaction(["docs", "remote_tail"], "readwrite");
      const txDone = idbTxDone(tx);
      txDone.catch(() => {});
      const docs = tx.objectStore("docs");
      const tail = tx.objectStore("remote_tail");
      const doc = await idbReq(docs.get(scopeKey));
      this._verifyFencedInTx(doc, scopeKey);

      // D6: Reject older epochs AND lower checkpoint LSNs inside the read-write transaction
      // so a queued stale checkpoint save can NEVER overwrite a newer epoch reset or cursor!
      const isOlderEpoch = checkpoint.epoch < doc.epoch;
      const isLowerLsnSameEpoch =
        checkpoint.epoch === doc.epoch &&
        doc.checkpointEpoch === doc.epoch &&
        doc.checkpointLsn !== null &&
        doc.checkpointLsn !== undefined &&
        atLsn < doc.checkpointLsn;
      if (isOlderEpoch || isLowerLsnSameEpoch) {
        tx.abort();
        await txDone.catch(() => {});
        await this._deleteBlobRefQuiet(cpRef);
        if (pendRef) await this._deleteBlobRefQuiet(pendRef);
        throw new JournalError(
          "StaleEpoch",
          `refusing stale checkpoint save (epoch ${checkpoint.epoch}@${atLsn} behind ${doc.epoch}@${doc.checkpointLsn})`
        );
      }

      const oldRefs = [];
      if (doc.checkpointRef) oldRefs.push(doc.checkpointRef);
      if (doc.pendingRef) oldRefs.push(doc.pendingRef);

      doc.epoch = checkpoint.epoch;
      doc.committedLsn = Math.max(doc.committedLsn || 0, atLsn);
      if (assignedPeer !== null && assignedPeer !== undefined && !doc.peerInitialized) {
        doc.peer = assignedPeer;
        doc.peerInitialized = true;
      }
      doc.checkpointEpoch = checkpoint.epoch;
      doc.checkpointLsn = atLsn;
      doc.checkpointRef = cpRef;
      doc.pendingRef = pendRef;
      docs.put(doc);

      const tailRows = await idbReq(tail.index("byScope").getAll(scopeKey));
      for (const row of tailRows) {
        if (row.lsn <= atLsn) {
          oldRefs.push(row.objRef);
          tail.delete([scopeKey, row.lsn]);
        }
      }

      await txDone;
      for (const ref of oldRefs) {
        await this._deleteBlobRefQuiet(ref);
      }
      return cpRef;
    });
  }

  async commitEpochResetAtomic(scope, branch, newEpoch, newFloorLsn, newPeer, newCheckpoint) {
    scope = writeScope(scope);
    [branch, newEpoch, newFloorLsn, newPeer, newCheckpoint] = journalPayload([branch, newEpoch, newFloorLsn, newPeer, newCheckpoint]);
    checkMetadata([branch.createdAtMs, branch.oldEpoch, branch.newEpoch, newEpoch,
      newFloorLsn, newPeer, newCheckpoint.epoch], [branch.branchId]);
    const scopeKey = scopeKeyOf(scope);
    return this._withDocMutationLock(scopeKey, async () => {
      // Reject a delayed retry before staging any immutable objects. Check again
      // inside the transaction that publishes the new checkpoint and clears rows.
      const validReset = doc =>
        branch.oldEpoch === doc.epoch && branch.newEpoch === newEpoch &&
        newCheckpoint.epoch === newEpoch && Number.isSafeInteger(newEpoch) &&
        newEpoch > doc.epoch && Number.isSafeInteger(newFloorLsn) &&
        newFloorLsn >= doc.committedLsn;
      const peek = this.db.transaction(["docs"], "readonly");
      const current = await idbReq(peek.objectStore("docs").get(scopeKey));
      this._verifyFencedInTx(current, scopeKey);
      if (!validReset(current)) {
        throw new JournalError("StaleEpoch", "reset does not advance the current document");
      }
      const captured = new Map();
      for (const entry of branch.unsentOutbox || []) {
        if (captured.has(entry.opId)) {
          throw new JournalError("OutboxCoverageMismatch", "duplicate operation in recovery branch");
        }
        captured.set(entry.opId, await this._checkOutboxRetry(scope, entry));
      }
      const branchPlain = new TextEncoder().encode(JSON.stringify(branch));
      const branchSealed = await sealBlob(
        this.cryptoKey,
        scope,
        branch.oldEpoch,
        "recovery",
        branch.createdAtMs,
        branchPlain
      );
      const branchRef = await this._writeBlob(this._allocFileName("recovery"), branchSealed);

      const { cpRef, pendRef } = await this._stageCheckpoint(scope, newFloorLsn, newCheckpoint);

      if (this.failNextIdbCommit) {
        this.failNextIdbCommit = false;
        throw new JournalError("IoFailed", "injected IndexedDB reset failure");
      }

      const tx = this.db.transaction(
        ["docs", "outbox", "remote_tail", "recovery_branches"],
        "readwrite"
      );
      const txDone = idbTxDone(tx);
      txDone.catch(() => {});
      const docs = tx.objectStore("docs");
      const outbox = tx.objectStore("outbox");
      const tail = tx.objectStore("remote_tail");
      const branches = tx.objectStore("recovery_branches");
      const doc = await idbReq(docs.get(scopeKey));
      this._verifyFencedInTx(doc, scopeKey);

      if (!validReset(doc)) {
        tx.abort();
        throw new JournalError("StaleEpoch", "reset does not advance the current document");
      }

      // C1: Reject colliding recovery branchId instead of silently overwriting an earlier branch.
      const existingBranch = await idbReq(branches.get([scopeKey, branch.branchId]));
      if (existingBranch) {
        tx.abort();
        throw new JournalError("DuplicateBranch", "recovery branch ID already exists");
      }

      // C10: Verify EVERY persisted old-epoch outbox entry is captured in `branch.unsentOutbox`
      // before deleting anything! If a concurrent/uncaptured edit exists, abort cleanly.
      const outRows = await idbReq(outbox.index("byScope").getAll(scopeKey));
      for (const row of outRows) {
        if (row.epoch <= branch.oldEpoch && captured.get(row.opId)?.path !== row.objRef.path) {
          tx.abort();
          throw new JournalError(
            "OutboxCoverageMismatch",
            `epoch reset aborted: outbox entry ${row.opId} is not captured in recovery branch`
          );
        }
      }

      const oldRefs = [];
      if (doc.checkpointRef) oldRefs.push(doc.checkpointRef);
      if (doc.pendingRef) oldRefs.push(doc.pendingRef);

      branches.add({
        scopeKey,
        branchId: branch.branchId,
        oldEpoch: branch.oldEpoch,
        createdAtMs: branch.createdAtMs,
        objRef: branchRef,
      });

      for (const row of outRows) {
        if (row.epoch <= branch.oldEpoch) {
          oldRefs.push(row.objRef);
          outbox.delete([scopeKey, row.opId]);
        }
      }
      const tailRows = await idbReq(tail.index("byScope").getAll(scopeKey));
      for (const row of tailRows) {
        oldRefs.push(row.objRef);
        tail.delete([scopeKey, row.lsn]);
      }

      doc.epoch = newEpoch;
      doc.committedLsn = newFloorLsn;
      doc.peer = newPeer;
      doc.peerInitialized = true;
      doc.peerCounter = 0;
      doc.maxEngineClock = 0;
      doc.checkpointEpoch = newEpoch;
      doc.checkpointLsn = newFloorLsn;
      doc.checkpointRef = cpRef;
      doc.pendingRef = pendRef;
      docs.put(doc);

      await txDone;
      for (const ref of oldRefs) {
        await this._deleteBlobRefQuiet(ref);
      }
    });
  }

  async loadDoc(scope) {
    const scopeKey = scopeKeyOf(scope);
    const tx = this.db.transaction(["docs", "outbox", "remote_tail", "recovery_branches"], "readonly");
    const txDone = idbTxDone(tx);
    txDone.catch(() => {});
    const [doc, outboxRows, tailRows, branchRows] = await Promise.all([
      idbReq(tx.objectStore("docs").get(scopeKey)),
      idbReq(tx.objectStore("outbox").index("byScope").getAll(scopeKey)),
      idbReq(tx.objectStore("remote_tail").index("byScope").getAll(scopeKey)),
      idbReq(tx.objectStore("recovery_branches").index("byScope").getAll(scopeKey)),
    ]);
    await txDone;
    if (!doc) {
      return null;
    }

    let docMutated = false;
    const updatedOutboxRows = [];
    const updatedTailRows = [];
    const updatedBranchRows = [];

    let committedCheckpoint = null;
    if (doc.checkpointRef) {
      const { bytes: sealed, discoveredBackend } = await this._readBlobWithDiscovery(
        doc.checkpointRef
      );
      const plain = await openBlob(
        this.cryptoKey,
        scope,
        doc.checkpointEpoch,
        "checkpoint",
        doc.checkpointLsn,
        sealed
      );
      if (discoveredBackend) {
        doc.checkpointRef = { ...doc.checkpointRef, backend: discoveredBackend };
        docMutated = true;
      }
      committedCheckpoint = JSON.parse(new TextDecoder().decode(plain));
      if (doc.pendingRef) {
        const { bytes: pSealed, discoveredBackend: pDiscovered } =
          await this._readBlobWithDiscovery(doc.pendingRef);
        const pPlain = await openBlob(
          this.cryptoKey,
          scope,
          doc.checkpointEpoch,
          doc.pendingRef.encoding === "json" ? "pending-json" : "pending",
          doc.checkpointLsn,
          pSealed
        );
        if (pDiscovered) {
          doc.pendingRef = { ...doc.pendingRef, backend: pDiscovered };
          docMutated = true;
        }
        const pending = new TextDecoder().decode(pPlain);
        committedCheckpoint.pending = doc.pendingRef.encoding === "json" ? JSON.parse(pending) : pending;
      }
    }

    outboxRows.sort((a, b) => a.epoch - b.epoch || a.localSeq - b.localSeq);
    const outbox = [];
    for (const row of outboxRows) {
      const { bytes: sealed, discoveredBackend } = await this._readBlobWithDiscovery(row.objRef);
      const plain = await openBlob(
        this.cryptoKey,
        scope,
        row.epoch,
        "outbox",
        row.localSeq,
        sealed
      );
      if (discoveredBackend) {
        updatedOutboxRows.push({
          ...row,
          objRef: { ...row.objRef, backend: discoveredBackend },
        });
      }
      outbox.push(JSON.parse(new TextDecoder().decode(plain)));
    }

    tailRows.sort((a, b) => a.lsn - b.lsn);
    const remoteTail = [];
    let verifiedLsn = committedCheckpoint ? doc.checkpointLsn : 0;
    for (const row of tailRows) {
      const { bytes: sealed, discoveredBackend } = await this._readBlobWithDiscovery(row.objRef);
      const plain = await openBlob(this.cryptoKey, scope, row.epoch, "remote", row.lsn, sealed);
      if (discoveredBackend) {
        updatedTailRows.push({
          ...row,
          objRef: { ...row.objRef, backend: discoveredBackend },
        });
      }
      const entry = JSON.parse(new TextDecoder().decode(plain));
      if (entry.epoch !== doc.epoch || entry.lsn !== row.lsn || row.epoch !== entry.epoch) {
        throw new JournalError("CorruptStorage", "remote row metadata mismatch");
      }
      if (entry.lsn === verifiedLsn + 1) verifiedLsn++;
      remoteTail.push(entry);
    }

    branchRows.sort((a, b) => a.createdAtMs - b.createdAtMs);
    const recoveryBranches = [];
    for (const row of branchRows) {
      const { bytes: sealed, discoveredBackend } = await this._readBlobWithDiscovery(row.objRef);
      const plain = await openBlob(
        this.cryptoKey,
        scope,
        row.oldEpoch,
        "recovery",
        row.createdAtMs,
        sealed
      );
      if (discoveredBackend) {
        updatedBranchRows.push({
          ...row,
          objRef: { ...row.objRef, backend: discoveredBackend },
        });
      }
      recoveryBranches.push(JSON.parse(new TextDecoder().decode(plain)));
    }

    // B3: Persist any newly discovered legacy v1 backend tags back to IndexedDB after
    // both digest verification AND authenticated decryption succeeded!
    if (
      docMutated ||
      updatedOutboxRows.length > 0 ||
      updatedTailRows.length > 0 ||
      updatedBranchRows.length > 0
    ) {
      const wtx = this.db.transaction(
        ["docs", "outbox", "remote_tail", "recovery_branches"],
        "readwrite"
      );
      const wtxDone = idbTxDone(wtx);
      wtxDone.catch(() => {});
      if (docMutated) {
        const curDoc = await idbReq(wtx.objectStore("docs").get(scopeKey));
        if (curDoc) {
          if (
            curDoc.checkpointRef &&
            doc.checkpointRef &&
            curDoc.checkpointRef.path === doc.checkpointRef.path &&
            !curDoc.checkpointRef.backend
          ) {
            curDoc.checkpointRef = { ...curDoc.checkpointRef, backend: doc.checkpointRef.backend };
          }
          if (
            curDoc.pendingRef &&
            doc.pendingRef &&
            curDoc.pendingRef.path === doc.pendingRef.path &&
            !curDoc.pendingRef.backend
          ) {
            curDoc.pendingRef = { ...curDoc.pendingRef, backend: doc.pendingRef.backend };
          }
          wtx.objectStore("docs").put(curDoc);
        }
      }
      for (const row of updatedOutboxRows) {
        const cur = await idbReq(wtx.objectStore("outbox").get([scopeKey, row.opId]));
        if (cur && cur.objRef && cur.objRef.path === row.objRef.path && !cur.objRef.backend) {
          wtx.objectStore("outbox").put({ ...cur, objRef: row.objRef });
        }
      }
      for (const row of updatedTailRows) {
        const cur = await idbReq(wtx.objectStore("remote_tail").get([scopeKey, row.lsn]));
        if (cur && cur.objRef && cur.objRef.path === row.objRef.path && !cur.objRef.backend) {
          wtx.objectStore("remote_tail").put({ ...cur, objRef: row.objRef });
        }
      }
      for (const row of updatedBranchRows) {
        const cur = await idbReq(
          wtx.objectStore("recovery_branches").get([scopeKey, row.branchId])
        );
        if (cur && cur.objRef && cur.objRef.path === row.objRef.path && !cur.objRef.backend) {
          wtx.objectStore("recovery_branches").put({ ...cur, objRef: row.objRef });
        }
      }
      await wtxDone;
    }

    return {
      scope: doc.scope,
      epoch: doc.epoch,
      committedLsn: verifiedLsn,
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
      const txDone = idbTxDone(tx);
      txDone.catch(() => {});
      const [docs, outbox, tail, branches] = await Promise.all([
        idbReq(tx.objectStore("docs").getAll()),
        idbReq(tx.objectStore("outbox").getAll()),
        idbReq(tx.objectStore("remote_tail").getAll()),
        idbReq(tx.objectStore("recovery_branches").getAll()),
      ]);
      await txDone;

      const referencedOpfs = new Set();
      const referencedIdb = new Set();
      const trackRef = (ref) => {
        if (!ref || !ref.path) return;
        if (ref.backend === "indexeddb-blobs") {
          referencedIdb.add(ref.path);
        } else if (ref.backend === "opfs") {
          referencedOpfs.add(ref.path);
        } else {
          // Legacy v1 ref without explicit backend tag: preserve in both sets.
          referencedOpfs.add(ref.path);
          referencedIdb.add(ref.path);
        }
      };
      for (const d of docs) {
        trackRef(d.checkpointRef);
        trackRef(d.pendingRef);
      }
      for (const o of outbox) trackRef(o.objRef);
      for (const t of tail) trackRef(t.objRef);
      for (const b of branches) trackRef(b.objRef);

      let removed = 0;
      let kept = 0;
      if (this.opfsDir) {
        const opfsFiles = await opfsListFiles(this.opfsDir);
        for (const name of opfsFiles) {
          if (!referencedOpfs.has(name)) {
            await opfsDeleteQuiet(this.opfsDir, name);
            removed += 1;
          } else {
            kept += 1;
          }
        }
      }
      if (this.db.objectStoreNames.contains("blobs")) {
        const idbFiles = await idbBlobListFiles(this.db);
        for (const name of idbFiles) {
          if (!referencedIdb.has(name)) {
            await idbBlobDeleteQuiet(this.db, name);
            removed += 1;
          } else {
            kept += 1;
          }
        }
      }
      return { removed, kept };
    });
  }
}
