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
      result = { ok: true, storageBackend: journal.storageBackend };
    } else if (op === "acquireLease") {
      const fence = await journal.acquireWriterLease(args.scope, args.leaseId);
      result = { fence };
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
        args.checkpoint
      );
      result = { ref };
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
    await call("priv2", "close");
    await page.evaluate(() => (window as any).killWorker("priv2"));
  }
);
