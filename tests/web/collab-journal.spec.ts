/**
 * S05-02 real browser IndexedDB + OPFS encrypted offline journal contract test.
 *
 * Runs in real Chromium, Firefox, and WebKit Dedicated Web Workers:
 * 1. Worker 1 acquires the writer lease, saves encrypted edits + checkpoint, leaves an
 *    interrupted-write orphan OPFS file, and writes a canary Arabic/Latin secret string.
 * 2. While Worker 1 is alive, Worker 2 attempts to acquire the writer lease on the SAME
 *    origin storage and receives `LeaseConflict`.
 * 3. Worker 1 is abruptly killed with `worker1.terminate()` (no clean close!).
 * 4. Raw OPFS files and raw IndexedDB records are inspected -> ZERO plaintext canary leaks.
 * 5. Worker 3 opens a brand-new `BrowserIndexedDbOpfsJournal` on the SAME persistent storage,
 *    takes over the lease with bumped `leaseFence`, runs coordinated orphan GC (deleting ONLY
 *    the unreferenced orphan while keeping all committed files), verifies every saved edit,
 *    checkpoint, and peer counter survived worker termination, and exercises atomic epoch
 *    reset rollback on injected IDB failure followed by clean atomic reset.
 */

import assert from "node:assert/strict";
import { once } from "node:events";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test, type TestContext } from "node:test";
import { chromium, firefox, webkit } from "playwright";

const journalSource = readFileSync(
  new URL("../../crates/maktab-wasm/js/collab_journal.mjs", import.meta.url),
  "utf8"
);

const workerSource = `
import { BrowserIndexedDbOpfsJournal } from "/collab_journal.mjs";

let journal = null;

self.onmessage = async (event) => {
  const { id, op, args } = event.data;
  try {
    let result = null;
    if (op === "open") {
      journal = await BrowserIndexedDbOpfsJournal.open(new Uint8Array(args.key), args.options);
      result = {
        ok: true,
        storageBackend: journal.storageBackend,
        storagePersisted: journal.storagePersisted ?? null,
        localSaveStatus:
          typeof journal.localSaveStatus === "function" ? journal.localSaveStatus() : null,
      };
    } else if (op === "acquireLease") {
      const fence = await journal.acquireWriterLease(args.scope, args.leaseId, args.initialPeer);
      result = { fence };
    } else if (op === "releaseLease") {
      await journal.releaseWriterLease(args.scope, args.leaseId);
    } else if (op === "remote") {
      await journal.appendCommittedRemoteAtomic(args.scope, args.row);
    } else if (op === "dropRows") {
      const tx = journal.db.transaction(["remote_tail"], "readwrite");
      const scope = args.scope;
      const key = scope.accountId + "|" + scope.region + "|" + scope.docId;
      for (const lsn of args.gaps) tx.objectStore("remote_tail").delete([key, lsn]);
      await new Promise((resolve, reject) => {
        tx.oncomplete = resolve;
        tx.onabort = reject;
      });
    } else if (op === "appendOutbox") {
      journal.failNextIdbCommit = Boolean(args.failNextIdbCommit);
      const ref = await journal.appendOutboxAtomic(
        args.scope,
        args.entry,
        args.peerCounter,
        args.maxEngineClock
      );
      result = { ref };
    } else if (op === "saveCheckpoint") {
      const ref = await journal.saveCommittedCheckpointAtomic(
        args.scope,
        args.atLsn,
        args.checkpoint,
        args.assignedPeer
      );
      result = { ref };
    } else if (op === "pruneOutbox") {
      await journal.pruneOutboxEntry(args.scope, args.opId);
      result = { ok: true };
    } else if (op === "commitEpochReset") {
      journal.failNextIdbCommit = Boolean(args.failNextIdbCommit);
      await journal.commitEpochResetAtomic(
        args.scope,
        args.branch,
        args.newEpoch,
        args.newFloorLsn,
        args.newPeer,
        args.newCheckpoint
      );
      result = { ok: true };
    } else if (op === "loadDoc") {
      result = await journal.loadDoc(args.scope);
    } else if (op === "gcOrphans") {
      result = await journal.recoverUnreferencedOpfs();
    } else if (op === "inspectRawStorage") {
      const opfsFiles = await journal.inspectRawBlobs();
      result = { opfsFiles, storageBackend: journal.storageBackend };
    } else if (op === "raceAppendAndReset") {
      const order = args.order || "reset-first";
      const makeReset = () =>
        journal
          .commitEpochResetAtomic(
            args.scope,
            args.branch,
            args.newEpoch,
            args.newFloorLsn,
            args.newPeer,
            args.newCheckpoint
          )
          .then(() => ({ ok: true }))
          .catch((e) => ({ ok: false, code: e?.code || "Unknown", message: e?.message || String(e) }));
      const makeAppend = () =>
        journal
          .appendOutboxAtomic(args.scope, args.concurrentEntry, args.peerCounter, args.maxEngineClock)
          .then((res) => ({ ok: true, res }))
          .catch((e) => ({ ok: false, code: e?.code || "Unknown", message: e?.message || String(e) }));
      if (order === "append-first") {
        const pAppend = makeAppend();
        const pReset = makeReset();
        const [appendRes, resetRes] = await Promise.all([pAppend, pReset]);
        result = { resetRes, appendRes };
      } else {
        const pReset = makeReset();
        const pAppend = makeAppend();
        const [resetRes, appendRes] = await Promise.all([pReset, pAppend]);
        result = { resetRes, appendRes };
      }
    } else if (op === "reapplyRecoverySelection") {
      journal.failNextIdbCommit = Boolean(args.failNextIdbCommit);
      result = await journal.reapplyRecoverySelectionAtomic(
        args.scope,
        args.branchId,
        args.indexedEntries,
        args.peerCounter,
        args.maxEngineClock
      );
    } else if (op === "seedPopulatedLegacyV1Opfs") {
      // Seed a REAL populated legacy v1 DB (no "blobs" store, no objRef.backend tags) with
      // real AES-GCM encrypted blobs stored in OPFS so B3 tests an upgraded populated v1 DB!
      const rawKey = new Uint8Array(args.key);
      const cryptoKey = await crypto.subtle.importKey("raw", rawKey, { name: "AES-GCM" }, false, [
        "encrypt",
        "decrypt",
      ]);
      const scope = args.scope;
      const scopeKey = scope.accountId + "|" + scope.region + "|" + scope.docId;
      const magic = new Uint8Array([0x4d, 0x4b, 0x53, 0x57]);
      const sealLegacy = async (epoch, kind, seq, obj) => {
        const iv = crypto.getRandomValues(new Uint8Array(12));
        const aad = new TextEncoder().encode(
          "maktab.journal.v1|" + scope.accountId + "|" + scope.region + "|" + scope.docId + "|" + epoch + "|" + kind + "|" + seq
        );
        const plain = new TextEncoder().encode(JSON.stringify(obj));
        const ct = new Uint8Array(
          await crypto.subtle.encrypt({ name: "AES-GCM", iv, additionalData: aad }, cryptoKey, plain)
        );
        const out = new Uint8Array(magic.length + iv.length + ct.length);
        out.set(magic, 0);
        out.set(iv, magic.length);
        out.set(ct, magic.length + iv.length);
        return out;
      };
      const shaHex = async (bytes) => {
        const dig = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
        return Array.from(dig, (b) => b.toString(16).padStart(2, "0")).join("");
      };
      const root = await navigator.storage.getDirectory();
      const dir = await root.getDirectoryHandle(args.opfsDirName, { create: true });
      const writeOpfs = async (name, bytes) => {
        const fh = await dir.getFileHandle(name, { create: true });
        const sh = await fh.createSyncAccessHandle();
        try {
          sh.truncate(0);
          sh.write(bytes, { at: 0 });
          sh.flush();
        } finally {
          sh.close();
        }
        // Deliberately NO "backend" property (legacy v1 objRef shape)!
        return { path: name, sha256: await shaHex(bytes), byteLen: bytes.byteLength };
      };

      const cpSealed = await sealLegacy(1, "checkpoint", 1, {
        epoch: 1,
        snapshot: "legacy-v1-cp:" + args.canary,
        pending: null,
      });
      const cpRef = await writeOpfs("legacy-v1-cp.mks1", cpSealed);
      const outEntry = {
        epoch: 1,
        localSeq: 1,
        opId: "legacy-v1-op-1",
        peer: 17,
        text: args.canary,
        state: "pending",
      };
      const outSealed = await sealLegacy(1, "outbox", 1, outEntry);
      const outRef = await writeOpfs("legacy-v1-outbox.mks1", outSealed);

      const db = await new Promise((resolve, reject) => {
        const req = indexedDB.open(args.dbName, 1);
        req.onupgradeneeded = () => {
          const d = req.result;
          if (!d.objectStoreNames.contains("docs")) d.createObjectStore("docs", { keyPath: "scopeKey" });
          if (!d.objectStoreNames.contains("outbox")) {
            const s = d.createObjectStore("outbox", { keyPath: ["scopeKey", "opId"] });
            s.createIndex("byScope", "scopeKey", { unique: false });
          }
          if (!d.objectStoreNames.contains("remote_tail")) {
            const s = d.createObjectStore("remote_tail", { keyPath: ["scopeKey", "lsn"] });
            s.createIndex("byScope", "scopeKey", { unique: false });
          }
          if (!d.objectStoreNames.contains("recovery_branches")) {
            const s = d.createObjectStore("recovery_branches", {
              keyPath: ["scopeKey", "branchId"],
            });
            s.createIndex("byScope", "scopeKey", { unique: false });
          }
        };
        req.onsuccess = () => resolve(req.result);
        req.onerror = () => reject(req.error);
      });
      await new Promise((resolve, reject) => {
        const tx = db.transaction(["docs", "outbox"], "readwrite");
        tx.objectStore("docs").put({
          scopeKey,
          scope,
          epoch: 1,
          committedLsn: 1,
          peer: 17,
          peerCounter: 1,
          maxEngineClock: 2,
          writerLease: null,
          leaseFence: 1,
          leaseUntilMs: null,
          checkpointEpoch: 1,
          checkpointLsn: 1,
          checkpointRef: cpRef,
          pendingRef: null,
          revoked: false,
        });
        tx.objectStore("outbox").put({
          scopeKey,
          opId: outEntry.opId,
          epoch: 1,
          localSeq: 1,
          objRef: outRef,
        });
        tx.oncomplete = () => resolve();
        tx.onerror = () => reject(tx.error);
      });
      db.close();
      result = { ok: true };
    } else if (op === "close") {
      journal.close();
      result = { ok: true };
    } else {
      throw new Error("unknown op: " + op);
    }
    self.postMessage({ id, ok: true, result });
  } catch (err) {
    self.postMessage({
      id,
      ok: false,
      error: {
        code: err?.code || "Unknown",
        message: err?.message || String(err),
        localized: err?.localized || null,
      },
    });
  }
};
`;

const pageHtml = `<!doctype html>
<html>
<head><meta charset="utf-8"><title>Collab Journal Test</title></head>
<body>
<script>
const workers = new Map();
let seq = 1;

window.spawnWorker = (name) => {
  const w = new Worker("/journal_worker.mjs", { type: "module" });
  const pending = new Map();
  w.onmessage = (ev) => {
    const msg = ev.data;
    const entry = pending.get(msg.id);
    if (!entry) return;
    pending.delete(msg.id);
    entry.resolve(msg);
  };
  w.onerror = (ev) => {
    for (const entry of pending.values()) {
      entry.resolve({ ok: false, error: { code: "WorkerError", message: ev.message } });
    }
    pending.clear();
  };
  workers.set(name, { w, pending });
  return true;
};

window.callWorker = (name, op, args = {}) => {
  const slot = workers.get(name);
  if (!slot) throw new Error("missing worker " + name);
  const id = seq++;
  return new Promise((resolve) => {
    slot.pending.set(id, { resolve });
    slot.w.postMessage({ id, op, args });
  });
};

window.killWorker = (name) => {
  const slot = workers.get(name);
  if (!slot) return false;
  slot.w.terminate();
  workers.delete(name);
  return true;
};

window.inspectRawIdbText = async (dbName) => {
  const db = await new Promise((resolve, reject) => {
    const req = indexedDB.open(dbName);
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
  const names = [...db.objectStoreNames];
  const tx = db.transaction(names, "readonly");
  const dumps = [];
  for (const storeName of names) {
    const rows = await new Promise((resolve, reject) => {
      const r = tx.objectStore(storeName).getAll();
      r.onsuccess = () => resolve(r.result);
      r.onerror = () => reject(r.error);
    });
    dumps.push(JSON.stringify(rows));
  }
  db.close();
  return dumps.join("\\n");
};
window.inspectRawIdbStore = async (dbName, storeName) => {
  const db = await new Promise((resolve, reject) => {
    const req = indexedDB.open(dbName);
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
  const tx = db.transaction([storeName], "readonly");
  const rows = await new Promise((resolve, reject) => {
    const r = tx.objectStore(storeName).getAll();
    r.onsuccess = () => resolve(r.result);
    r.onerror = () => reject(r.error);
  });
  db.close();
  return rows;
};
window.createLegacyV1Db = async (dbName) => {
  await new Promise((resolve, reject) => {
    const req = indexedDB.open(dbName, 1);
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
      // Deliberately NO "blobs" store in legacy v1 DB!
    };
    req.onsuccess = () => {
      req.result.close();
      resolve();
    };
    req.onerror = () => reject(req.error);
  });
};
</script>
</body>
</html>`;

async function serveHarness(t: TestContext) {
  const server = createServer((req, res) => {
    if (req.url === "/collab_journal.mjs") {
      res.writeHead(200, { "content-type": "application/javascript; charset=utf-8" });
      res.end(journalSource);
      return;
    }
    if (req.url === "/journal_worker.mjs") {
      res.writeHead(200, { "content-type": "application/javascript; charset=utf-8" });
      res.end(workerSource);
      return;
    }
    res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    res.end(pageHtml);
  });
  server.listen(0, "127.0.0.1");
  t.after(() => server.close());
  await once(server, "listening");
  const addr = server.address();
  assert.ok(addr && typeof addr !== "string");
  return `http://127.0.0.1:${addr.port}`;
}

for (const engine of [chromium, firefox, webkit]) {
  const browserName = engine.name();

  test(
    `${browserName} persists encrypted IndexedDB+OPFS journal across worker termination, coordinates leases, and GCs orphans`,
    async (t) => {
      const origin = await serveHarness(t);
      // Use a real persistent browser profile so OPFS (`navigator.storage.getDirectory()`)
      // is backed by disk in all engines (WebKit rejects OPFS in ephemeral/private contexts).
      const userDataDir = mkdtempSync(join(tmpdir(), `maktab-journal-${browserName}-`));
      const context = await engine.launchPersistentContext(userDataDir);
      t.after(async () => {
        await context.close();
        rmSync(userDataDir, { recursive: true, force: true });
      });
      const page = context.pages()[0] ?? (await context.newPage());
      await page.goto(origin);

      const dbName = `maktab.collab.test.${browserName}.${Date.now()}`;
      const opfsDirName = `maktab-opfs-${browserName}-${Date.now()}`;
      const key = Array.from({ length: 32 }, (_, i) => (0x3c + i) & 0xff);
      const scope = {
        accountId: "00000000-0000-0000-0000-00000000a101",
        region: "me-ksa",
        docId: "00000000-0000-0000-0000-00000000d101",
      };
      const canary = "CANARY_WEB_PERSIST_تَقْرِير_٣_A1";

      const call = (name: string, op: string, args: Record<string, unknown> = {}) =>
        page.evaluate(({ n, o, a }) => (window as any).callWorker(n, o, a), {
          n: name,
          o: op,
          a: args,
        });
      const assertOk = (res: any, label: string) => {
        assert.equal(
          res.ok,
          true,
          `${browserName} ${label} failed: ${JSON.stringify(res.error ?? res)}`
        );
      };

      // 1. Worker 1 opens real IndexedDB + OPFS, acquires lease, saves encrypted edits + checkpoint,
      //    and simulates an interrupted IDB commit leaving 1 unreferenced orphan blob.
      await page.evaluate(() => (window as any).spawnWorker("w1"));
      const open1 = await call("w1", "open", { key, options: { dbName, opfsDirName } });
      assertOk(open1, "w1.open");
      if (browserName === "chromium" || browserName === "firefox") {
        assert.equal(open1.result.storageBackend, "opfs");
      }
      const lease1 = await call("w1", "acquireLease", { scope, leaseId: "lease-worker-1" });
      assertOk(lease1, "w1.acquireLease");
      assert.equal(lease1.result.fence, 1);

      const saveCp = await call("w1", "saveCheckpoint", {
        scope,
        atLsn: 1,
        checkpoint: { epoch: 1, snapshot: `cp:${canary}`, pending: null },
      });
      assertOk(saveCp, "w1.saveCheckpoint");

      const saveEdit1 = await call("w1", "appendOutbox", {
        scope,
        entry: {
          epoch: 1,
          localSeq: 1,
          peerCounter: 1,
          opId: "op-1",
          peer: 11,
          text: canary,
          state: "pending",
        },
        peerCounter: 1,
        maxEngineClock: 5,
      });
      assertOk(saveEdit1, "w1.appendOutbox");

      // Interrupted write: OPFS object written & verified, then IDB commit fails -> orphan file!
      const failedOrphan = await call("w1", "appendOutbox", {
        scope,
        entry: {
          epoch: 1,
          localSeq: 2,
          peerCounter: 2,
          opId: "op-orphan",
          peer: 11,
          text: `ORPHAN_${canary}`,
          state: "pending",
        },
        peerCounter: 2,
        maxEngineClock: 6,
        failNextIdbCommit: true,
      });
      assert.equal(failedOrphan.ok, false);
      assert.equal(failedOrphan.error.code, "IoFailed");

      // 2. While Worker 1 is alive, Worker 2 MUST hit LeaseConflict on the same storage!
      await page.evaluate(() => (window as any).spawnWorker("w2"));
      assertOk(await call("w2", "open", { key, options: { dbName, opfsDirName } }), "w2.open");
      const conflict = await call("w2", "acquireLease", { scope, leaseId: "lease-worker-2" });
      assert.equal(conflict.ok, false);
      assert.equal(conflict.error.code, "LeaseConflict");
      await call("w2", "close");
      await page.evaluate(() => (window as any).killWorker("w2"));

      // 3. Abruptly terminate Worker 1 (simulating tab crash / hard kill without close!).
      await page.evaluate(() => (window as any).killWorker("w1"));

      // 4. Reload the page and spawn a brand-new Worker 3 with a newly built journal on the SAME storage!
      await page.reload();
      await page.evaluate(() => (window as any).spawnWorker("w3"));
      assertOk(await call("w3", "open", { key, options: { dbName, opfsDirName } }), "w3.open");

      // Assert ZERO plaintext canary in raw OPFS files AND raw IndexedDB metadata!
      const rawOpfs = await call("w3", "inspectRawStorage");
      assertOk(rawOpfs, "w3.inspectRawStorage");
      assert.equal(rawOpfs.result.opfsFiles.length, 3, "checkpoint + outbox + 1 orphan");
      for (const f of rawOpfs.result.opfsFiles) {
        assert.ok(!f.text.includes(canary), `OPFS file ${f.name} leaked plaintext!`);
      }
      const rawIdb = await page.evaluate((n) => (window as any).inspectRawIdbText(n), dbName);
      assert.ok(!rawIdb.includes(canary), "IndexedDB leaked plaintext!");

      // Worker 3 takes over crashed Worker 1's lease with bumped fence = 2!
      const lease3 = await call("w3", "acquireLease", { scope, leaseId: "lease-worker-3" });
      assertOk(lease3, "w3.acquireLease");
      assert.equal(lease3.result.fence, 2);

      // Coordinated orphan GC deletes ONLY the 1 orphan and preserves all 2 committed files!
      const gc = await call("w3", "gcOrphans");
      assertOk(gc, "w3.gcOrphans");
      assert.deepEqual(gc.result, { removed: 1, kept: 2 });

      // Reloaded state matches everything Worker 1 saved before termination!
      const loaded = await call("w3", "loadDoc", { scope });
      assertOk(loaded, "w3.loadDoc");
      assert.equal(loaded.result.committedLsn, 1);
      assert.equal(loaded.result.peerCounter, 1);
      assert.equal(loaded.result.leaseFence, 2);
      assert.equal(loaded.result.committedCheckpoint.snapshot, `cp:${canary}`);
      assert.equal(loaded.result.outbox.length, 1);
      assert.equal(loaded.result.outbox[0].opId, "op-1");
      assert.equal(loaded.result.outbox[0].text, canary);

      // 5. Atomic epoch reset rollback on injected failure preserves op-1, then succeeds cleanly.
      const failedReset = await call("w3", "commitEpochReset", {
        scope,
        branch: {
          branchId: "branch-1",
          oldEpoch: 1,
          newEpoch: 2,
          createdAtMs: 5000,
          unsentOutbox: loaded.result.outbox,
        },
        newEpoch: 2,
        newFloorLsn: 10,
        newPeer: 22,
        newCheckpoint: { epoch: 2, snapshot: "shallow-e2", pending: null },
        failNextIdbCommit: true,
      });
      assert.equal(failedReset.ok, false);
      const afterFailedReset = await call("w3", "loadDoc", { scope });
      assert.equal(afterFailedReset.result.epoch, 1);
      assert.equal(afterFailedReset.result.outbox.length, 1);
      assert.equal(afterFailedReset.result.recoveryBranches.length, 0);

      const okReset = await call("w3", "commitEpochReset", {
        scope,
        branch: {
          branchId: "branch-1",
          oldEpoch: 1,
          newEpoch: 2,
          createdAtMs: 5000,
          unsentOutbox: loaded.result.outbox,
        },
        newEpoch: 2,
        newFloorLsn: 10,
        newPeer: 22,
        newCheckpoint: { epoch: 2, snapshot: "shallow-e2", pending: null },
      });
      assert.equal(okReset.ok, true);
      const afterReset = await call("w3", "loadDoc", { scope });
      assert.equal(afterReset.result.epoch, 2);
      assert.equal(afterReset.result.committedLsn, 10);
      assert.equal(afterReset.result.outbox.length, 0);
      assert.equal(afterReset.result.recoveryBranches.length, 1);
      assert.equal(afterReset.result.recoveryBranches[0].unsentOutbox[0].text, canary);

      await call("w3", "close");
      await page.evaluate(() => (window as any).killWorker("w3"));
    }
  );
}

test(
  "webkit ephemeral (private-window) context falls back to encrypted IndexedDB blobs or reports StorageUnavailable in English and Arabic",
  async (t) => {
    const origin = await serveHarness(t);
    const browser = await webkit.launch();
    t.after(() => browser.close());
    // Ephemeral context models Safari Private Browsing where OPFS may be refused.
    const context = await browser.newContext();
    const page = await context.newPage();
    await page.goto(origin);

    const dbName = `maktab.collab.ephemeral.${Date.now()}`;
    const opfsDirName = `maktab-opfs-ephemeral-${Date.now()}`;
    const key = Array.from({ length: 32 }, (_, i) => (0x5a + i) & 0xff);
    const scope = {
      accountId: "00000000-0000-0000-0000-00000000a202",
      region: "me-ksa",
      docId: "00000000-0000-0000-0000-00000000d202",
    };
    const canary = "CANARY_PRIVATE_WINDOW_تَقْرِير_٢";

    const call = (name: string, op: string, args: Record<string, unknown> = {}) =>
      page.evaluate(({ n, o, a }) => (window as any).callWorker(n, o, a), {
        n: name,
        o: op,
        a: args,
      });

    await page.evaluate(() => (window as any).spawnWorker("priv1"));
    const openRes = await call("priv1", "open", { key, options: { dbName, opfsDirName } });
    if (!openRes.ok) {
      // If the browser blocks all storage in private mode, it must fail explicitly with
      // StorageUnavailable and English + Arabic messages (never pretending to save).
      assert.equal(
        openRes.error.code,
        "StorageUnavailable",
        `unexpected error in ephemeral webkit: ${JSON.stringify(openRes.error)}`
      );
      assert.ok(openRes.error.localized?.en && openRes.error.localized?.ar);
      await page.evaluate(() => (window as any).killWorker("priv1"));
      return;
    }

    // Otherwise, the encrypted fallback must genuinely persist across worker termination + reload
    // with zero plaintext leaks in raw storage.
    const lease1 = await call("priv1", "acquireLease", { scope, leaseId: "priv-lease-1" });
    assert.equal(lease1.ok, true, `priv1.acquireLease failed: ${JSON.stringify(lease1.error)}`);
    const save1 = await call("priv1", "appendOutbox", {
      scope,
      entry: {
        epoch: 1,
        localSeq: 1,
        peerCounter: 1,
        opId: "priv-op-1",
        peer: 19,
        text: canary,
        state: "pending",
      },
      peerCounter: 1,
      maxEngineClock: 3,
    });
    assert.equal(save1.ok, true, `priv1.appendOutbox failed: ${JSON.stringify(save1.error)}`);
    await page.evaluate(() => (window as any).killWorker("priv1"));

    await page.reload();
    await page.evaluate(() => (window as any).spawnWorker("priv2"));
    const open2 = await call("priv2", "open", { key, options: { dbName, opfsDirName } });
    assert.equal(open2.ok, true, `priv2.open failed: ${JSON.stringify(open2.error)}`);
    const rawBlobs = await call("priv2", "inspectRawStorage");
    assert.equal(rawBlobs.ok, true, `priv2.inspectRawStorage failed: ${JSON.stringify(rawBlobs.error)}`);
    for (const f of rawBlobs.result.opfsFiles) {
      assert.ok(!f.text.includes(canary), `private storage blob ${f.name} leaked plaintext!`);
    }
    const rawIdb = await page.evaluate((n) => (window as any).inspectRawIdbText(n), dbName);
    assert.ok(!rawIdb.includes(canary), "private IndexedDB leaked plaintext!");
    const loaded = await call("priv2", "loadDoc", { scope });
    assert.equal(loaded.ok, true, `priv2.loadDoc failed: ${JSON.stringify(loaded.error)}`);
    assert.equal(loaded.result.outbox.length, 1);
    assert.equal(loaded.result.outbox[0].text, canary);
    // C6: ephemeral / unpersisted browser storage MUST NOT claim plain SavedOnDevice!
    assert.ok(
      open2.result.localSaveStatus &&
        open2.result.localSaveStatus.code === "SavedInSessionOnly" &&
        open2.result.localSaveStatus.en !== "Saved on device" &&
        open2.result.localSaveStatus.ar !== "حُفظ على الجهاز",
      `C6: ephemeral/unpersisted window must use truthful session-only EN/AR wording, got: ${JSON.stringify(open2.result.localSaveStatus)}`
    );
    await call("priv2", "close");
    await page.evaluate(() => (window as any).killWorker("priv2"));
  }
);

test(
  "C7 + C10 + C1: switching OPFS<->IndexedDB blobs, v1->v2 upgrade, dual-backend GC, concurrent reset protection, and duplicate branch rejection",
  async (t) => {
    const origin = await serveHarness(t);
    const userDataDir = mkdtempSync(join(tmpdir(), "maktab-journal-c7-c10-"));
    const context = await chromium.launchPersistentContext(userDataDir);
    t.after(async () => {
      await context.close();
      rmSync(userDataDir, { recursive: true, force: true });
    });
    const page = context.pages()[0] ?? (await context.newPage());
    await page.goto(origin);

    const dbName = `maktab.collab.c7c10.${Date.now()}`;
    const opfsDirName = `maktab-opfs-c7c10-${Date.now()}`;
    const key = Array.from({ length: 32 }, (_, i) => (0x71 + i) & 0xff);
    const scope = {
      accountId: "00000000-0000-0000-0000-00000000c710",
      region: "me-ksa",
      docId: "00000000-0000-0000-0000-00000000d710",
    };

    const call = (name: string, op: string, args: Record<string, unknown> = {}) =>
      page.evaluate(({ n, o, a }) => (window as any).callWorker(n, o, a), {
        n: name,
        o: op,
        a: args,
      });
    const assertOk = (res: any, label: string) => {
      assert.equal(res.ok, true, `${label} failed: ${JSON.stringify(res.error ?? res)}`);
    };

    // C7 part 1: Pre-create a legacy v1 DB WITHOUT the "blobs" object store, then open
    // in forced "indexeddb-blobs" mode -> MUST upgrade to v2 and create "blobs" store!
    await page.evaluate((n) => (window as any).createLegacyV1Db(n), dbName);

    await page.evaluate(() => (window as any).spawnWorker("w_idb"));
    const openIdb = await call("w_idb", "open", {
      key,
      options: { dbName, opfsDirName, forceBackend: "indexeddb-blobs" },
    });
    assertOk(openIdb, "w_idb.open after v1->v2 upgrade");
    assert.equal(openIdb.result.storageBackend, "indexeddb-blobs");
    assertOk(await call("w_idb", "acquireLease", { scope, leaseId: "l-idb" }), "w_idb.acquireLease");

    // Write op-idb-1 + an orphan in indexeddb-blobs backend.
    assertOk(
      await call("w_idb", "appendOutbox", {
        scope,
        entry: { epoch: 1, localSeq: 1, peerCounter: 1, opId: "op-idb-1", peer: 11, text: "from-idb" },
        peerCounter: 1,
        maxEngineClock: 1,
      }),
      "w_idb.appendOutbox(op-idb-1)"
    );
    const idbOrphan = await call("w_idb", "appendOutbox", {
      scope,
      entry: { epoch: 1, localSeq: 2, peerCounter: 2, opId: "op-idb-orphan", peer: 11, text: "orphan-idb" },
      peerCounter: 2,
      maxEngineClock: 2,
      failNextIdbCommit: true,
    });
    assert.equal(idbOrphan.ok, false);
    await call("w_idb", "close");
    await page.evaluate(() => (window as any).killWorker("w_idb"));

    // C7 part 2: Switch IndexedDB -> OPFS! Must read op-idb-1 AND write op-opfs-2 + OPFS orphan!
    await page.evaluate(() => (window as any).spawnWorker("w_opfs"));
    const openOpfs = await call("w_opfs", "open", {
      key,
      options: { dbName, opfsDirName, forceBackend: "opfs" },
    });
    assertOk(openOpfs, "w_opfs.open");
    assert.equal(openOpfs.result.storageBackend, "opfs");
    assertOk(await call("w_opfs", "acquireLease", { scope, leaseId: "l-opfs" }), "w_opfs.acquireLease");
    const loadedAfterSwitch1 = await call("w_opfs", "loadDoc", { scope });
    assertOk(loadedAfterSwitch1, "C7: loadDoc after IDB->OPFS switch");
    assert.equal(loadedAfterSwitch1.result.outbox.length, 1);
    assert.equal(loadedAfterSwitch1.result.outbox[0].text, "from-idb");

    assertOk(
      await call("w_opfs", "appendOutbox", {
        scope,
        entry: { epoch: 1, localSeq: 2, peerCounter: 2, opId: "op-opfs-2", peer: 11, text: "from-opfs" },
        peerCounter: 2,
        maxEngineClock: 2,
      }),
      "w_opfs.appendOutbox(op-opfs-2)"
    );
    const opfsOrphan = await call("w_opfs", "appendOutbox", {
      scope,
      entry: { epoch: 1, localSeq: 3, peerCounter: 3, opId: "op-opfs-orphan", peer: 11, text: "orphan-opfs" },
      peerCounter: 3,
      maxEngineClock: 3,
      failNextIdbCommit: true,
    });
    assert.equal(opfsOrphan.ok, false);

    // Dual-backend orphan GC must remove BOTH orphans (1 IDB + 1 OPFS) while keeping BOTH live blobs!
    const gcDual = await call("w_opfs", "gcOrphans");
    assertOk(gcDual, "C7: dual-backend GC");
    assert.deepEqual(gcDual.result, { removed: 2, kept: 2 });

    await call("w_opfs", "close");
    await page.evaluate(() => (window as any).killWorker("w_opfs"));

    // C7 part 3: Switch OPFS -> IndexedDB! Must still read BOTH op-idb-1 AND op-opfs-2!
    await page.evaluate(() => (window as any).spawnWorker("w_idb2"));
    assertOk(
      await call("w_idb2", "open", {
        key,
        options: { dbName, opfsDirName, forceBackend: "indexeddb-blobs" },
      }),
      "w_idb2.open"
    );
    assertOk(await call("w_idb2", "acquireLease", { scope, leaseId: "l-idb2" }), "w_idb2.acquireLease");
    const loadedAfterSwitch2 = await call("w_idb2", "loadDoc", { scope });
    assertOk(loadedAfterSwitch2, "C7: loadDoc after OPFS->IDB switch");
    assert.deepEqual(
      loadedAfterSwitch2.result.outbox.map((e: any) => e.text),
      ["from-idb", "from-opfs"]
    );

    // C10: Reset missing an outbox op (or racing with a concurrent append) MUST NOT delete uncaptured edits!
    const staleReset = await call("w_idb2", "commitEpochReset", {
      scope,
      branch: {
        branchId: "branch-stale-missing-op2",
        oldEpoch: 1,
        newEpoch: 2,
        createdAtMs: 9001,
        unsentOutbox: [loadedAfterSwitch2.result.outbox[0]],
      },
      newEpoch: 2,
      newFloorLsn: 5,
      newPeer: 33,
      newCheckpoint: { epoch: 2, snapshot: "e2", pending: null },
    });
    assert.equal(
      staleReset.ok,
      false,
      "C10: commitEpochResetAtomic MUST reject reset when an old-epoch outbox edit is missing from branch.unsentOutbox"
    );
    const stillIntact = await call("w_idb2", "loadDoc", { scope });
    assert.equal(stillIntact.result.epoch, 1);
    assert.equal(stillIntact.result.outbox.length, 2, "C10: uncaptured edit must survive aborted reset");

    // B4 queue order 1: `append` queued BEFORE `reset` -> append commits op-race-before under epoch 1,
    // reset (capturing only earlier 2 ops) MUST abort with OutboxCoverageMismatch so op-race-before is never lost!
    const raceAppendFirst = await call("w_idb2", "raceAppendAndReset", {
      order: "append-first",
      scope,
      branch: {
        branchId: "branch-race-aborted",
        oldEpoch: 1,
        newEpoch: 2,
        createdAtMs: 9002,
        unsentOutbox: stillIntact.result.outbox,
      },
      newEpoch: 2,
      newFloorLsn: 5,
      newPeer: 33,
      newCheckpoint: { epoch: 2, snapshot: "e2", pending: null },
      concurrentEntry: {
        epoch: 1,
        localSeq: 3,
        peerCounter: 3,
        opId: "op-race-before",
        peer: 11,
        text: "concurrent-append-first",
      },
      peerCounter: 3,
      maxEngineClock: 3,
    });
    assertOk(raceAppendFirst, "B4: raceAppendAndReset (append-first)");
    assert.equal(raceAppendFirst.result.appendRes.ok, true);
    assert.equal(
      raceAppendFirst.result.resetRes.ok,
      false,
      "B4: reset missing newly queued append MUST abort cleanly"
    );
    const afterAppendFirst = await call("w_idb2", "loadDoc", { scope });
    assert.equal(afterAppendFirst.result.epoch, 1);
    assert.equal(afterAppendFirst.result.peer, 11);
    assert.equal(afterAppendFirst.result.outbox.length, 3);
    assert.ok(afterAppendFirst.result.outbox.some((e: any) => e.opId === "op-race-before"));

    // B4 queue order 2: `reset` queued BEFORE stale old-epoch `append` ->
    // reset switches to epoch 2, peer 33; queued old-epoch append MUST NOT overwrite peer 33
    // or insert an epoch-1 row into outbox, and MUST save op-race-after into recoveryBranches!
    const raceResetFirst = await call("w_idb2", "raceAppendAndReset", {
      order: "reset-first",
      scope,
      branch: {
        branchId: "branch-race-committed",
        oldEpoch: 1,
        newEpoch: 2,
        createdAtMs: 9003,
        unsentOutbox: afterAppendFirst.result.outbox,
      },
      newEpoch: 2,
      newFloorLsn: 5,
      newPeer: 33,
      newCheckpoint: { epoch: 2, snapshot: "e2", pending: null },
      concurrentEntry: {
        epoch: 1,
        localSeq: 4,
        peerCounter: 4,
        opId: "op-race-after",
        peer: 11,
        text: "stale-queued-saved-to-recovery",
      },
      peerCounter: 4,
      maxEngineClock: 4,
    });
    assertOk(raceResetFirst, "B4: raceAppendAndReset (reset-first)");
    assert.equal(raceResetFirst.result.resetRes.ok, true);
    assert.equal(raceResetFirst.result.appendRes.ok, true);
    const afterRace = await call("w_idb2", "loadDoc", { scope });
    assertOk(afterRace, "afterRace.loadDoc");
    assert.equal(afterRace.result.epoch, 2, "B4: epoch must remain 2 after stale append");
    assert.equal(
      afterRace.result.peer,
      33,
      "B4: queued old-epoch append MUST NOT overwrite new peer 33 back to 11!"
    );
    assert.equal(
      afterRace.result.peerCounter,
      0,
      "B4: queued old-epoch append MUST NOT pollute new epoch peerCounter!"
    );
    assert.equal(
      afterRace.result.outbox.length,
      0,
      "B4: stale old-epoch append MUST NOT enter new-epoch outbox!"
    );
    const savedInRecovery = afterRace.result.recoveryBranches.some((b: any) =>
      (b.unsentOutbox || []).some((e: any) => e.opId === "op-race-after")
    );
    assert.equal(
      savedInRecovery,
      true,
      `B4: queued old-epoch append op-race-after MUST be saved to recoveryBranches! after=${JSON.stringify(afterRace.result)}`
    );

    // C1 (browser): UNCONDITIONAL duplicate branchId rejection assertion!
    assert.ok(
      afterRace.result.recoveryBranches.length >= 2,
      "expected both reset branch and stale-append recovery branch"
    );
    const existingId = afterRace.result.recoveryBranches[0].branchId;
    const dupBranch = await call("w_idb2", "commitEpochReset", {
      scope,
      branch: {
        branchId: existingId,
        oldEpoch: afterRace.result.epoch,
        newEpoch: afterRace.result.epoch + 1,
        createdAtMs: 9999,
        unsentOutbox: afterRace.result.outbox,
      },
      newEpoch: afterRace.result.epoch + 1,
      newFloorLsn: 20,
      newPeer: 44,
      newCheckpoint: { epoch: afterRace.result.epoch + 1, snapshot: "e3", pending: null },
    });
    assert.equal(
      dupBranch.ok,
      false,
      "C1 (browser): duplicate recovery branchId must be rejected instead of overwriting"
    );

    await call("w_idb2", "close");
    await page.evaluate(() => (window as any).killWorker("w_idb2"));
  }
);

test(
  "B3: populated v1 IndexedDB upgrade probes both backends, verifies contents, and persists discovered backend tag",
  async (t) => {
    const origin = await serveHarness(t);
    const userDataDir = mkdtempSync(join(tmpdir(), "maktab-journal-b3-"));
    const context = await chromium.launchPersistentContext(userDataDir);
    t.after(async () => {
      await context.close();
      rmSync(userDataDir, { recursive: true, force: true });
    });
    const page = context.pages()[0] ?? (await context.newPage());
    await page.goto(origin);

    const dbName = `maktab.collab.b3.${Date.now()}`;
    const opfsDirName = `maktab-opfs-b3-${Date.now()}`;
    const key = Array.from({ length: 32 }, (_, i) => (0x41 + i) & 0xff);
    const scope = {
      accountId: "00000000-0000-0000-0000-00000000b301",
      region: "me-ksa",
      docId: "00000000-0000-0000-0000-00000000b302",
    };
    const canary = "B3_LEGACY_V1_OPFS_محتوى_قديم";

    const call = (name: string, op: string, args: Record<string, unknown> = {}) =>
      page.evaluate(({ n, o, a }) => (window as any).callWorker(n, o, a), {
        n: name,
        o: op,
        a: args,
      });
    const assertOk = (res: any, label: string) => {
      assert.equal(res.ok, true, `${label} failed: ${JSON.stringify(res.error ?? res)}`);
    };

    // 1. Seed a REAL populated legacy v1 IndexedDB database whose rows have NO objRef.backend
    //    and whose encrypted blobs live in OPFS.
    await page.evaluate(() => (window as any).spawnWorker("seeder"));
    assertOk(
      await call("seeder", "seedPopulatedLegacyV1Opfs", {
        dbName,
        opfsDirName,
        key,
        scope,
        canary,
      }),
      "seedPopulatedLegacyV1Opfs"
    );
    await page.evaluate(() => (window as any).killWorker("seeder"));

    // 2. Open journal in "indexeddb-blobs" mode (today's backend != OPFS!) upgrading v1 -> v3.
    await page.evaluate(() => (window as any).spawnWorker("reader"));
    const opened = await call("reader", "open", {
      key,
      options: { dbName, opfsDirName, forceBackend: "indexeddb-blobs" },
    });
    assertOk(opened, "B3: open upgraded populated v1 DB");
    assert.equal(opened.result.storageBackend, "indexeddb-blobs");

    // 3. loadDoc MUST probe both backends, verify SHA-256 + AES-GCM, decrypt canary, AND
    //    persist `backend: "opfs"` back onto the IDB rows!
    const loaded = await call("reader", "loadDoc", { scope });
    assertOk(loaded, "B3: loadDoc on upgraded populated v1 DB");
    assert.equal(loaded.result.committedCheckpoint.snapshot, `legacy-v1-cp:${canary}`);
    assert.equal(loaded.result.outbox.length, 1);
    assert.equal(loaded.result.outbox[0].text, canary);

    assertOk(await call("reader", "acquireLease", { scope, leaseId: "retry" }), "legacy lease");
    const retry = { scope, entry: loaded.result.outbox[0], peerCounter: 1, maxEngineClock: 1 };
    assertOk(await call("reader", "appendOutbox", retry), "legacy retry without peerCounter");
    const fresh = await call("reader", "appendOutbox", {
      ...retry, entry: { ...retry.entry, opId: "fresh" },
    });
    assert.equal(fresh.error.code, "InvalidPayload");
    assert.deepEqual((await call("reader", "loadDoc", { scope })).result.outbox, loaded.result.outbox);

    const rawDocs = await page.evaluate(
      ({ d, s }) => (window as any).inspectRawIdbStore(d, s),
      { d: dbName, s: "docs" }
    );
    const rawOutbox = await page.evaluate(
      ({ d, s }) => (window as any).inspectRawIdbStore(d, s),
      { d: dbName, s: "outbox" }
    );
    assert.equal(
      rawDocs[0].checkpointRef.backend,
      "opfs",
      `B3: discovered backend must be persisted onto docs.checkpointRef, got ${JSON.stringify(rawDocs[0].checkpointRef)}`
    );
    assert.equal(
      rawOutbox[0].objRef.backend,
      "opfs",
      `B3: discovered backend must be persisted onto outbox.objRef, got ${JSON.stringify(rawOutbox[0].objRef)}`
    );

    await call("reader", "close");
    await page.evaluate(() => (window as any).killWorker("reader"));
  }
);

for (const engine of [chromium, firefox, webkit]) {
  const browserName = engine.name();
  test(
    `B2 (${browserName}): recovery reapply persists (branchId, intentIndex) -> opId across worker kill for same and overlapping selections`,
    async (t) => {
      const origin = await serveHarness(t);
      const userDataDir = mkdtempSync(join(tmpdir(), `maktab-journal-b2-${browserName}-`));
      const context = await engine.launchPersistentContext(userDataDir);
      t.after(async () => {
        await context.close();
        rmSync(userDataDir, { recursive: true, force: true });
      });
      const page = context.pages()[0] ?? (await context.newPage());
      await page.goto(origin);

      const dbName = `maktab.collab.b2.${browserName}.${Date.now()}`;
      const opfsDirName = `maktab-opfs-b2-${browserName}-${Date.now()}`;
      const key = Array.from({ length: 32 }, (_, i) => (0x62 + i) & 0xff);
      const scope = {
        accountId: "00000000-0000-0000-0000-00000000b201",
        region: "me-ksa",
        docId: "00000000-0000-0000-0000-00000000b202",
      };
      const call = (name: string, op: string, args: Record<string, unknown> = {}) =>
        page.evaluate(({ n, o, a }) => (window as any).callWorker(n, o, a), {
          n: name,
          o: op,
          a: args,
        });
      const assertOk = (res: any, label: string) => {
        assert.equal(
          res.ok,
          true,
          `${browserName} ${label} failed: ${JSON.stringify(res.error ?? res)}`
        );
      };

      await page.evaluate(() => (window as any).spawnWorker("w1"));
      assertOk(await call("w1", "open", { key, options: { dbName, opfsDirName } }), "w1.open");
      assertOk(await call("w1", "acquireLease", { scope, leaseId: "b2-l1" }), "w1.acquireLease");

      const first = await call("w1", "reapplyRecoverySelection", {
        scope,
        branchId: "branch-b2-1",
        indexedEntries: [
          {
            intentIndex: 0,
            entry: { epoch: 2, localSeq: 1, peerCounter: 1, opId: "op-re-0", peer: 22, text: "A" },
          },
          {
            intentIndex: 1,
            entry: { epoch: 2, localSeq: 2, peerCounter: 2, opId: "op-re-1", peer: 22, text: "B" },
          },
        ],
        peerCounter: 2,
        maxEngineClock: 2,
      });
      assertOk(first, "B2: initial reapply [0, 1]");
      assert.equal(first.result.appliedCount, 2);
      assert.equal(first.result.reusedCount, 0);

      // Kill worker immediately after commit (simulating crash before caller receives response!).
      await page.evaluate(() => (window as any).killWorker("w1"));
      await page.reload();
      await page.evaluate(() => (window as any).spawnWorker("w2"));
      assertOk(await call("w2", "open", { key, options: { dbName, opfsDirName } }), "w2.open");
      assertOk(await call("w2", "acquireLease", { scope, leaseId: "b2-l2" }), "w2.acquireLease");

      // 1. Reapply SAME selection [0, 1] with fresh candidate opIds -> MUST return original opIds, 0 new rows!
      const sameRetry = await call("w2", "reapplyRecoverySelection", {
        scope,
        branchId: "branch-b2-1",
        indexedEntries: [
          {
            intentIndex: 0,
            entry: { epoch: 2, localSeq: 3, peerCounter: 3, opId: "op-dup-0", peer: 22, text: "A" },
          },
          {
            intentIndex: 1,
            entry: { epoch: 2, localSeq: 4, peerCounter: 4, opId: "op-dup-1", peer: 22, text: "B" },
          },
        ],
        peerCounter: 4,
        maxEngineClock: 4,
      });
      assertOk(sameRetry, "B2: retry same selection [0, 1]");
      assert.equal(sameRetry.result.appliedCount, 0);
      assert.equal(sameRetry.result.reusedCount, 2);
      assert.deepEqual(
        sameRetry.result.results.map((r: any) => r.opId),
        ["op-re-0", "op-re-1"]
      );

      // 2. Reapply OVERLAPPING selection [1, 2] -> index 1 reuses "op-re-1", ONLY index 2 is applied!
      const overlap = await call("w2", "reapplyRecoverySelection", {
        scope,
        branchId: "branch-b2-1",
        indexedEntries: [
          {
            intentIndex: 1,
            entry: { epoch: 2, localSeq: 5, peerCounter: 5, opId: "op-dup-1b", peer: 22, text: "B" },
          },
          {
            intentIndex: 2,
            entry: { epoch: 2, localSeq: 6, peerCounter: 3, opId: "op-re-2", peer: 22, text: "C" },
          },
        ],
        peerCounter: 3,
        maxEngineClock: 3,
      });
      assertOk(overlap, "B2: overlapping selection [1, 2]");
      assert.equal(overlap.result.appliedCount, 1);
      assert.equal(overlap.result.reusedCount, 1);
      assert.deepEqual(
        overlap.result.results.map((r: any) => r.opId),
        ["op-re-1", "op-re-2"]
      );

      const loaded = await call("w2", "loadDoc", { scope });
      assertOk(loaded, "B2: loadDoc");
      assert.deepEqual(
        loaded.result.outbox.map((e: any) => e.opId),
        ["op-re-0", "op-re-1", "op-re-2"]
      );

      await call("w2", "close");
      await page.evaluate(() => (window as any).killWorker("w2"));
    }
  );
}

test(
  "D6 + D7: stale checkpoint save cannot overwrite newer epoch/LSN, and fresh browser joining epoch-2 document appends ordinary edits to outbox",
  async (t) => {
    const origin = await serveHarness(t);
    const userDataDir = mkdtempSync(join(tmpdir(), "maktab-journal-d6-d7-"));
    const context = await chromium.launchPersistentContext(userDataDir);
    t.after(async () => {
      await context.close();
      rmSync(userDataDir, { recursive: true, force: true });
    });
    const page = context.pages()[0] ?? (await context.newPage());
    await page.goto(origin);

    const key = Array.from({ length: 32 }, (_, i) => (0x81 + i) & 0xff);
    const call = (name: string, op: string, args: Record<string, unknown> = {}) =>
      page.evaluate(({ n, o, a }) => (window as any).callWorker(n, o, a), {
        n: name,
        o: op,
        a: args,
      });
    const assertOk = (res: any, label: string) => {
      assert.equal(res.ok, true, `${label} failed: ${JSON.stringify(res.error ?? res)}`);
    };

    // D6 on BOTH storage backends ("opfs" and "indexeddb-blobs"):
    for (const backend of ["opfs", "indexeddb-blobs"]) {
      const dbName = `maktab.collab.d6.${backend}.${Date.now()}`;
      const opfsDirName = `maktab-opfs-d6-${backend}-${Date.now()}`;
      const scope = {
        accountId: "00000000-0000-0000-0000-00000000d601",
        region: "me-ksa",
        docId: "00000000-0000-0000-0000-00000000d602",
      };
      await page.evaluate(() => (window as any).spawnWorker("wd6"));
      assertOk(
        await call("wd6", "open", { key, options: { dbName, opfsDirName, forceBackend: backend } }),
        `D6 (${backend}): open`
      );
      assertOk(await call("wd6", "acquireLease", { scope, leaseId: "d6-l1" }), "D6: acquireLease");
      assertOk(
        await call("wd6", "commitEpochReset", {
          scope,
          branch: {
            branchId: "d6-branch-1",
            oldEpoch: 1,
            newEpoch: 2,
            createdAtMs: 1000,
            unsentOutbox: [],
          },
          newEpoch: 2,
          newFloorLsn: 10,
          newPeer: 22,
          newCheckpoint: { epoch: 2, snapshot: "e2-lsn10", pending: null },
        }),
        "D6: reset to epoch 2 @ 10"
      );

      // Queued epoch-1 checkpoint MUST be rejected!
      const staleE1 = await call("wd6", "saveCheckpoint", {
        scope,
        atLsn: 99,
        checkpoint: { epoch: 1, snapshot: "stale-e1-overwrite", pending: null },
      });
      assert.equal(
        staleE1.ok,
        false,
        `D6 (${backend}): stale epoch-1 checkpoint save MUST be rejected after epoch-2 reset`
      );

      // Lower-LSN checkpoint in epoch 2 MUST also be rejected!
      const staleLsn = await call("wd6", "saveCheckpoint", {
        scope,
        atLsn: 5,
        checkpoint: { epoch: 2, snapshot: "stale-e2-lsn5", pending: null },
      });
      assert.equal(
        staleLsn.ok,
        false,
        `D6 (${backend}): lower-LSN checkpoint save MUST be rejected`
      );

      const docAfterD6 = await call("wd6", "loadDoc", { scope });
      assertOk(docAfterD6, "D6: loadDoc");
      assert.equal(docAfterD6.result.epoch, 2);
      assert.equal(docAfterD6.result.committedLsn, 10);
      assert.equal(docAfterD6.result.committedCheckpoint.snapshot, "e2-lsn10");
      await call("wd6", "close");
      await page.evaluate(() => (window as any).killWorker("wd6"));
    }

    // D7: Brand-new browser joins an already-reset epoch-2 document, installs epoch-2 checkpoint,
    //     and makes its FIRST ordinary edit with assigned peer 19 -> MUST go to outbox, NOT recovery!
    const dbName7 = `maktab.collab.d7.${Date.now()}`;
    const opfsDirName7 = `maktab-opfs-d7-${Date.now()}`;
    const scope7 = {
      accountId: "00000000-0000-0000-0000-00000000d701",
      region: "me-ksa",
      docId: "00000000-0000-0000-0000-00000000d702",
    };
    await page.evaluate(() => (window as any).spawnWorker("wd7"));
    assertOk(
      await call("wd7", "open", { key, options: { dbName: dbName7, opfsDirName: opfsDirName7 } }),
      "D7: open"
    );
    assertOk(
      await call("wd7", "acquireLease", { scope: scope7, leaseId: "d7-l1" }),
      "D7: acquireLease"
    );
    assertOk(
      await call("wd7", "saveCheckpoint", {
        scope: scope7,
        atLsn: 10,
        checkpoint: { epoch: 2, snapshot: "joined-at-epoch-2", pending: null },
      }),
      "D7: save initial epoch-2 checkpoint"
    );
    assertOk(
      await call("wd7", "appendOutbox", {
        scope: scope7,
        entry: {
          epoch: 2,
          localSeq: 1,
          peerCounter: 1,
          opId: "d7-ordinary-edit",
          peer: 19,
          text: "first-edit-on-epoch-2",
        },
        peerCounter: 1,
        maxEngineClock: 1,
      }),
      "D7: append ordinary edit on epoch 2"
    );
    const docAfterD7 = await call("wd7", "loadDoc", { scope: scope7 });
    assertOk(docAfterD7, "D7: loadDoc");
    assert.equal(
      docAfterD7.result.outbox.length,
      1,
      `D7: ordinary edit on joined epoch-2 document MUST go to outbox, not recovery! doc=${JSON.stringify(docAfterD7.result)}`
    );
    assert.equal(docAfterD7.result.outbox[0].opId, "d7-ordinary-edit");
    assert.equal(docAfterD7.result.peer, 19);
    assert.equal(docAfterD7.result.recoveryBranches.length, 0);

    await call("wd7", "close");
    await page.evaluate(() => (window as any).killWorker("wd7"));
  }
);

test(
  "Seeded randomized browser journal durability model across OPFS and IndexedDB backends",
  { timeout: 120_000 },
  async (t) => {
    const origin = await serveHarness(t);
    const userDataDir = mkdtempSync(join(tmpdir(), "maktab-pw-rand-"));
    const context = await chromium.launchPersistentContext(userDataDir);
    t.after(async () => {
      await context.close();
      rmSync(userDataDir, { recursive: true, force: true });
    });

    const page = context.pages()[0] ?? (await context.newPage());
    await page.goto(origin);
    const call = (name: string, op: string, args: Record<string, unknown> = {}) =>
      page.evaluate(({ n, o, a }) => (window as any).callWorker(n, o, a), {
        n: name,
        o: op,
        a: args,
      });
    const assertOk = (res: any, label: string) => {
      assert.equal(res.ok, true, `${label} failed: ${JSON.stringify(res.error ?? res)}`);
    };

    // Deterministic SplitMix32 PRNG.
    const makeRng = (seed: number) => {
      let state = seed >>> 0;
      return () => {
        state = (state + 0x9e3779b9) >>> 0;
        let z = state;
        z = Math.imul(z ^ (z >>> 16), 0x85ebca6b) >>> 0;
        z = Math.imul(z ^ (z >>> 13), 0xc2b2ae35) >>> 0;
        return ((z ^ (z >>> 16)) >>> 0) / 0x100000000;
      };
    };

    const seeds = [0x1001, 0x2002, 0x3003, 0x4004];
    const key = Array.from({ length: 32 }, (_, i) => (i * 29 + 13) & 0xff);

    for (const seed of seeds) {
      const rng = makeRng(seed);
      const dbName = `maktab.collab.rand.${seed}.${Date.now()}`;
      const opfsDirName = `maktab-opfs-rand-${seed}-${Date.now()}`;
      const scope = {
        accountId: `00000000-0000-0000-0000-${seed.toString(16).padStart(12, "0")}`,
        region: "me-ksa",
        docId: `11111111-1111-1111-1111-${seed.toString(16).padStart(12, "0")}`,
      };
      const canary = `CANARY-BROWSER-RAND-${seed}`;

      // Reference model state.
      let modelEpoch = 1;
      let modelCommittedLsn = 0;
      let modelPeer = 11;
      let modelPeerCounter = 0;
      let modelLocalSeq = 0;
      let modelOutbox = new Map<string, { epoch: number; text: string }>();
      let modelBranches = new Map<string, { oldEpoch: number; ops: string[] }>();
      let modelReapplied = new Map<string, Map<number, string>>();
      let branchSeq = 0;
      let workerGen = 0;
      let workerId = `w-rand-${seed}-0`;
      let currentBackend: "opfs" | "indexeddb-blobs" = seed % 2 === 0 ? "opfs" : "indexeddb-blobs";

      const openWorker = async (backend: "opfs" | "indexeddb-blobs") => {
        workerGen += 1;
        workerId = `w-rand-${seed}-${workerGen}`;
        await page.evaluate((id) => (window as any).spawnWorker(id), workerId);
        assertOk(
          await call(workerId, "open", {
            key,
            options: { dbName, opfsDirName, forceBackend: backend },
          }),
          `seed=${seed} open(${backend})`
        );
        assertOk(
          await call(workerId, "acquireLease", { scope, leaseId: `lease-${workerGen}` }),
          `seed=${seed} acquireLease`
        );
      };

      await openWorker(currentBackend);

      for (let step = 0; step < 30; step++) {
        const roll = rng();
        if (roll < 0.30) {
          // Ordinary outbox append (mix of ASCII, Arabic, and canary markers).
          modelLocalSeq += 1;
          modelPeerCounter += 1;
          const opId = `op-${seed}-${step}-${modelPeerCounter}`;
          const text = `${canary}:s${step}:مرحبا`;
          const res = await call(workerId, "appendOutbox", {
            scope,
            entry: {
              epoch: modelEpoch,
              localSeq: modelLocalSeq,
              peerCounter: modelPeerCounter,
              opId,
              peer: modelPeer,
              text,
            },
            peerCounter: modelPeerCounter,
            maxEngineClock: modelPeerCounter,
          });
          assertOk(res, `seed=${seed} step=${step} appendOutbox`);
          modelOutbox.set(opId, { epoch: modelEpoch, text });
        } else if (roll < 0.45) {
          // Advance committed checkpoint (valid higher LSN).
          modelCommittedLsn += 1 + Math.floor(rng() * 3);
          const res = await call(workerId, "saveCheckpoint", {
            scope,
            atLsn: modelCommittedLsn,
            checkpoint: {
              epoch: modelEpoch,
              snapshot: `cp-e${modelEpoch}-lsn${modelCommittedLsn}-${canary}`,
              pending: null,
            },
          });
          assertOk(res, `seed=${seed} step=${step} saveCheckpoint`);
        } else if (roll < 0.57) {
          // D6: Attempt a stale checkpoint save (older epoch or lower LSN) -> MUST be rejected!
          const staleEpoch = modelEpoch > 1 && rng() < 0.5 ? modelEpoch - 1 : modelEpoch;
          const staleLsn =
            staleEpoch < modelEpoch
              ? modelCommittedLsn + 50
              : Math.max(0, modelCommittedLsn - 1);
          if (staleEpoch < modelEpoch || staleLsn < modelCommittedLsn) {
            const res = await call(workerId, "saveCheckpoint", {
              scope,
              atLsn: staleLsn,
              checkpoint: { epoch: staleEpoch, snapshot: "STALE-MUST-REJECT", pending: null },
            });
            assert.equal(
              res.ok,
              false,
              `seed=${seed} step=${step} D6: stale checkpoint (epoch=${staleEpoch}, lsn=${staleLsn}) MUST fail`
            );
          }
        } else if (roll < 0.69 && modelOutbox.size > 0) {
          // D9: Durably prune a covered outbox op (matching ACK <= committed_lsn).
          const [opId] = Array.from(modelOutbox.keys());
          const res = await call(workerId, "pruneOutbox", { scope, opId });
          assertOk(res, `seed=${seed} step=${step} pruneOutbox`);
          modelOutbox.delete(opId);
        } else if (roll < 0.80) {
          // Atomic epoch reset with full outbox coverage + new peer.
          const docNow = await call(workerId, "loadDoc", { scope });
          assertOk(docNow, `seed=${seed} step=${step} loadDoc before reset`);
          branchSeq += 1;
          const branchId = `br-${seed}-${branchSeq}`;
          const oldEpoch = modelEpoch;
          const nextEpoch = modelEpoch + 1;
          const nextFloor = modelCommittedLsn + 2;
          const nextPeer = modelPeer + 7;
          const res = await call(workerId, "commitEpochReset", {
            scope,
            branch: {
              branchId,
              oldEpoch,
              newEpoch: nextEpoch,
              createdAtMs: 1000 + step,
              unsentOutbox: docNow.result?.outbox || [],
            },
            newEpoch: nextEpoch,
            newFloorLsn: nextFloor,
            newPeer: nextPeer,
            newCheckpoint: { epoch: nextEpoch, snapshot: `e${nextEpoch}-lsn${nextFloor}`, pending: null },
          });
          assertOk(res, `seed=${seed} step=${step} commitEpochReset`);
          modelBranches.set(branchId, {
            oldEpoch,
            ops: Array.from(modelOutbox.keys()),
          });
          modelEpoch = nextEpoch;
          modelCommittedLsn = nextFloor;
          modelPeer = nextPeer;
          modelPeerCounter = 0;
          modelOutbox.clear();
        } else if (roll < 0.90 && modelBranches.size > 0) {
          // B2 / D3: Reapply overlapping selection from an existing recovery branch twice!
          const [branchId] = Array.from(modelBranches.keys());
          const branchMap = modelReapplied.get(branchId) || new Map<number, string>();
          modelReapplied.set(branchId, branchMap);
          const indices = [0, 1].filter(() => rng() < 0.8);
          if (indices.length === 0) indices.push(0);
          const entries = indices.map((idx) => {
            const candidateOp = `reapply-${seed}-${branchId}-${idx}-${step}`;
            modelLocalSeq += 1;
            modelPeerCounter += 1;
            return {
              intentIndex: idx,
              entry: {
                epoch: modelEpoch,
                localSeq: modelLocalSeq,
                peerCounter: modelPeerCounter,
                opId: candidateOp,
                peer: modelPeer,
                text: `reapplied-${idx}-${canary}`,
              },
            };
          });
          const res = await call(workerId, "reapplyRecoverySelection", {
            scope,
            branchId,
            indexedEntries: entries,
            peerCounter: modelPeerCounter,
            maxEngineClock: modelPeerCounter,
          });
          assertOk(res, `seed=${seed} step=${step} reapplyRecoverySelection`);
          for (let i = 0; i < indices.length; i++) {
            const idx = indices[i];
            const returnedOp = res.result.results[i].opId;
            if (branchMap.has(idx)) {
              assert.equal(
                returnedOp,
                branchMap.get(idx),
                `seed=${seed} step=${step} B2/D3: repeated intent index ${idx} MUST return original opId`
              );
            } else {
              branchMap.set(idx, returnedOp);
              modelOutbox.set(returnedOp, {
                epoch: modelEpoch,
                text: entries[i].entry.text,
              });
            }
          }
        } else {
          // Abrupt worker termination + reload (optionally switching OPFS <-> IDB backend!).
          await page.evaluate((id) => (window as any).killWorker(id), workerId);
          if (rng() < 0.5) {
            currentBackend = currentBackend === "opfs" ? "indexeddb-blobs" : "opfs";
          }
          await openWorker(currentBackend);
          assertOk(await call(workerId, "gcOrphans"), `seed=${seed} step=${step} gcOrphans`);
        }

        // Quiet-point invariant verification after EVERY step!
        const loaded = await call(workerId, "loadDoc", { scope });
        assertOk(loaded, `seed=${seed} step=${step} quiet-point loadDoc`);
        if (loaded.result) {
          assert.equal(
            loaded.result.epoch,
            modelEpoch,
            `seed=${seed} step=${step}: epoch mismatch`
          );
          assert.equal(
            loaded.result.committedLsn,
            modelCommittedLsn,
            `seed=${seed} step=${step}: committedLsn mismatch`
          );
          const actualOpIds = new Set((loaded.result.outbox || []).map((e: any) => e.opId));
          assert.equal(
            actualOpIds.size,
            (loaded.result.outbox || []).length,
            `seed=${seed} step=${step}: duplicate outbox opIds detected`
          );
          assert.deepEqual(
            Array.from(actualOpIds).sort(),
            Array.from(modelOutbox.keys()).sort(),
            `seed=${seed} step=${step}: outbox diverged from reference model`
          );
          assert.equal(
            (loaded.result.recoveryBranches || []).length,
            modelBranches.size,
            `seed=${seed} step=${step}: recovery branch count mismatch`
          );
        }
      }

      // Final raw storage encryption check: ZERO plaintext canary leaks in OPFS or IndexedDB!
      const raw = await call(workerId, "inspectRawStorage");
      assertOk(raw, `seed=${seed} inspectRawStorage`);
      for (const f of raw.result.opfsFiles) {
        assert.equal(
          f.text.includes(canary),
          false,
          `seed=${seed}: plaintext canary leaked in raw storage blob ${f.name}`
        );
      }
      const rawIdb = await page.evaluate((n) => (window as any).inspectRawIdbText(n), dbName);
      assert.equal(
        rawIdb.includes(canary),
        false,
        `seed=${seed}: plaintext canary leaked in raw IndexedDB metadata`
      );
      await call(workerId, "close");
      await page.evaluate((id) => (window as any).killWorker(id), workerId);
    }
  }
);

for (const backend of ["opfs", "indexeddb-blobs"]) {
  for (const scenario of ["incomplete branch", "append collision", "reapply collision", "late reset", "tail gaps", "binary payload"]) {
    test(`review loss: ${scenario} on ${backend}`, async t => {
      const origin = await serveHarness(t);
      const browser = await chromium.launch();
      t.after(() => browser.close());
      const page = await browser.newPage();
      await page.goto(origin);
      await page.evaluate(() => (window as any).spawnWorker("review"));
      const scope = { accountId: "fixture", region: "me-ksa", docId: "note" };
      const call = (op: string, args: Record<string, unknown> = {}) =>
        page.evaluate(({ op, args }) => (window as any).callWorker("review", op, args),
          { op, args: { scope, ...args } });
      const ok = async (op: string, args: Record<string, unknown> = {}) => {
        const reply = await call(op, args);
        assert.equal(reply.ok, true, JSON.stringify(reply.error));
        return reply.result;
      };
      await ok("open", { key: Array(32).fill(7), options: { forceBackend: backend } });
      await ok("acquireLease", { leaseId: "writer" });
      if (scenario === "tail gaps") {
        await ok("saveCheckpoint", { atLsn: 1, checkpoint: { epoch: 1, snapshot: "base" } });
        const rows = [2, 3, 4, 5].map(lsn => ({ lsn, epoch: 1, opId: String(lsn), raw: [lsn] }));
        for (const row of rows) await ok("remote", { row });
        for (const gaps of [[2], [2, 4]]) {
          await ok("dropRows", { gaps });
          assert.equal((await ok("loadDoc")).committedLsn, 1);
          for (const row of rows) {
            if (!gaps.includes(row.lsn)) {
              const conflict = await call("remote", { row: { ...row, raw: [99] } });
              assert.equal(conflict.error.code, "DuplicateConflict");
            }
            await ok("remote", { row });
          }
          await ok("gcOrphans");
          const doc = await ok("loadDoc");
          assert.equal(doc.committedLsn, 5);
          assert.deepEqual(doc.remoteTail, rows);
        }
        return;
      }
      const entry = { epoch: 1, peer: 7, peerCounter: 1, localSeq: 1, opId: "one", text: "kept" };
      const counters = { peerCounter: 1, maxEngineClock: 1 };
      if (scenario === "binary payload") {
        await ok("saveCheckpoint", { atLsn: 1, checkpoint: { epoch: 1, snapshot: "base" } });
        const before = await ok("loadDoc");
        // Construct values in the browser so the automation transport cannot coerce them.
        const codes = await page.evaluate(async ({ scope, entry, counters }) => {
          const call = async (op: string, args: object) => {
            const reply = await (window as any).callWorker("review", op, { scope, ...args });
            return reply.ok ? "ok" : reply.error.code;
          };
          const write = (raw: unknown) => Promise.all([
            call("appendOutbox", { entry: { ...entry, raw }, ...counters }),
            call("remote", { row: { lsn: 2, epoch: 1, opId: "two", raw } }),
          ]);
          const invalid = [Uint8Array.of(12).buffer, { nested: [Uint8Array.of(13).buffer] },
            new Uint16Array(1), new Map(), new Set(), undefined, NaN, 1n];
          const rejected = [];
          for (const value of invalid) rejected.push(await write(value));
          const unchanged = await (window as any).callWorker("review", "loadDoc", { scope });
          return { rejected, unchanged: unchanged.result, first: await write(Uint8Array.of(12)),
            same: await write([12]), changed: await write(Uint8Array.of(13)),
            unsupported: await write(Uint8Array.of(13).buffer) };
        }, { scope, entry, counters });
        for (const pair of codes.rejected) assert.deepEqual(pair, ["InvalidPayload", "InvalidPayload"]);
        assert.deepEqual(codes.unchanged, before);
        assert.deepEqual(codes.first, ["ok", "ok"]);
        assert.deepEqual(codes.same, ["ok", "ok"]);
        assert.deepEqual(codes.changed, ["DuplicateConflict", "DuplicateConflict"]);
        assert.deepEqual(codes.unsupported, ["InvalidPayload", "InvalidPayload"]);
        const saved = await ok("loadDoc");
        assert.deepEqual(saved.outbox[0].raw, [12]);
        assert.deepEqual(saved.remoteTail[0].raw, [12]);
        return;
      }
      await ok("appendOutbox", { entry, ...counters });
      await ok("appendOutbox", { entry, ...counters });
      const reset = { branch: { branchId: "branch", oldEpoch: 1, newEpoch: 2, createdAtMs: 1,
        unsentOutbox: [entry] }, newEpoch: 2, newFloorLsn: 10, newPeer: 8,
        newCheckpoint: { epoch: 2, snapshot: "new", pending: null } };
      if (scenario === "late reset") {
        await ok("commitEpochReset", reset);
        await ok("saveCheckpoint", { atLsn: 15, checkpoint: { epoch: 2, snapshot: "latest" } });
        await ok("appendOutbox", { entry: { ...entry, epoch: 2, peer: 8, opId: "two" }, ...counters });
      }
      const before = await ok("loadDoc");
      const changed = { ...entry, text: "different" };
      const result = scenario === "append collision"
        ? await call("appendOutbox", { entry: changed, ...counters })
        : scenario === "reapply collision"
          ? await call("reapplyRecoverySelection", { branchId: "prior", ...counters,
              indexedEntries: [{ intentIndex: 0, entry: changed }] })
          : await call("commitEpochReset", { ...reset, branch: { ...reset.branch,
              branchId: "delayed", unsentOutbox: scenario === "late reset" ? [entry] : [{ opId: "one" }] } });
      await ok("gcOrphans");
      const after = await ok("loadDoc");
      assert.equal(result.ok, false, "must refuse a stale or conflicting write");
      assert.equal(result.error.code, scenario === "late reset" ? "StaleEpoch" : "DuplicateConflict");
      assert.deepEqual(after, before, "the original payload and cursor must survive GC");
    });
  }
}

// Transfer binary values through postMessage inside the browser, then terminate
// the entire writer before inspecting any value in a fresh worker.
for (const backend of ["opfs", "indexeddb-blobs"]) {
  test(`journal write matrix survives restart on ${backend}`, async t => {
    const origin = await serveHarness(t);
    const browser = await chromium.launch();
    t.after(() => browser.close());
    const page = await browser.newPage();
    await page.goto(origin);
    const cases = await page.evaluate(async backend => {
      const api = window as any;
      const open = async (name: string) => {
        api.spawnWorker(name);
        const reply = await api.callWorker(name, "open", {
          key: Array(32).fill(7), options: { forceBackend: backend },
        });
        if (!reply.ok) throw Error(reply.error.message);
      };
      await open("writer");
      const results = [];
      for (const kind of ["plain", "bytes", "buffer"]) {
        const bytes = Uint8Array.of(1, 2, 255);
        const raw = kind === "plain" ? "text" : kind === "bytes" ? bytes : bytes.buffer;
        const number = kind === "plain" ? 7 : raw;
        const id = kind === "plain" ? "writer" : raw;
        const entry = { epoch: 1, peer: 7, localSeq: 1, peerCounter: 1, opId: "one" };
        const counters = { peerCounter: 1, maxEngineClock: 1 };
        const reset = {
          branch: { branchId: "saved", oldEpoch: 1, newEpoch: 2, createdAtMs: 1, unsentOutbox: [] },
          newEpoch: 2, newFloorLsn: 1, newPeer: 8, newCheckpoint: { epoch: 2 },
        };
        const writes: [string, string, object][] = [
          ["peer", "acquireLease", { leaseId: "writer", initialPeer: number }],
          ["lease", "acquireLease", { leaseId: id }],
          ["release", "releaseLease", { leaseId: id }],
          ["prune", "pruneOutbox", { opId: kind === "plain" ? "one" : raw }],
          ["counter", "appendOutbox", { ...counters, entry, peerCounter: number }],
          ["outbox", "appendOutbox", { ...counters, entry: { ...entry, raw } }],
          ["remote", "remote", { row: { epoch: 1, lsn: 1, raw } }],
          ["reapply", "reapplyRecoverySelection", { ...counters, branchId: "prior",
            indexedEntries: [{ intentIndex: 0, entry: { ...entry, raw } }] }],
          ["snapshot", "saveCheckpoint", { atLsn: 1, checkpoint: { epoch: 1, snapshot: raw } }],
          ["pending", "saveCheckpoint", { atLsn: 1, checkpoint: { epoch: 1, pending: raw } }],
          ["assignedPeer", "saveCheckpoint", { atLsn: 1, assignedPeer: number, checkpoint: { epoch: 1 } }],
          ["branch", "commitEpochReset", { ...reset, branch: { ...reset.branch, raw } }],
          ["reset", "commitEpochReset", { ...reset, newCheckpoint: { epoch: 2, pending: raw } }],
          ["floor", "commitEpochReset", { ...reset, newFloorLsn: number }],
        ];
        for (const [field, op, args] of writes) {
          const scope = { accountId: "local", region: "me-ksa", docId: kind + "-" + field };
          const call = (op: string, args: object = {}) =>
            api.callWorker("writer", op, { scope, ...args });
          if (op !== "acquireLease" && !(await call("acquireLease", { leaseId: "writer" })).ok)
            throw Error("fixture lease");
          if (field === "prune" && !(await call("appendOutbox", { entry, ...counters })).ok)
            throw Error("fixture append");
          const before = await call("loadDoc");
          const reply = await call(op, args);
          results.push({ field, kind, scope, before: before.result, error: reply.error?.code });
        }
      }
      api.killWorker("writer");
      await open("reader");
      return Promise.all(results.map(async result => {
        const loaded = await api.callWorker("reader", "loadDoc", { scope: result.scope });
        if (!loaded.ok) throw Error(loaded.error.message);
        return { ...result, doc: loaded.result };
      }));
    }, backend);
    for (const { field, kind, before, error, doc } of cases) {
      const label = field + " " + kind;
      const metadata = ["peer", "lease", "release", "prune", "counter", "assignedPeer", "floor"];
      if (kind === "buffer" || (kind === "bytes" && metadata.includes(field))) {
        assert.equal(error, "InvalidPayload", label);
        assert.deepEqual(doc, before, label);
        continue;
      }
      assert.equal(error, undefined, label);
      const values: Record<string, unknown> = {
        peer: doc.peer, lease: doc.writerLease, release: doc.writerLease, prune: doc.outbox.length,
        counter: doc.peerCounter, outbox: doc.outbox[0]?.raw, remote: doc.remoteTail[0]?.raw,
        reapply: doc.outbox[0]?.raw, snapshot: doc.committedCheckpoint?.snapshot,
        pending: doc.committedCheckpoint?.pending, assignedPeer: doc.peer,
        branch: doc.recoveryBranches[0]?.raw, reset: doc.committedCheckpoint?.pending,
        floor: doc.committedLsn,
      };
      const expected: Record<string, unknown> = {
        peer: 7, lease: "writer", release: null, prune: 0, counter: 7, assignedPeer: 7, floor: 7,
      };
      assert.deepEqual(values[field], metadata.includes(field) ? expected[field] :
        kind === "bytes" ? [1, 2, 255] : "text", label);
    }
  });
}
