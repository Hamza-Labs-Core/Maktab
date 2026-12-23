import { boundary } from "./ranges.mjs";
import init, { Replica } from "./replica.js";
import { BrowserIndexedDbOpfsJournal } from "./journal.mjs";

let replica, journal, scope, socket, ticket, id;
let handshake,
  delay = 500,
  stopped = false,
  revision = 0,
  chain = Promise.resolve(),
  retry;
function enqueue(task) {
  chain = chain
    .then(async () => {
      if (!stopped) await task();
    })
    .catch((error) => {
      stopped = true;
      socket?.close();
      postMessage({
        error: true,
        reason: String(error?.code ?? error?.message ?? error).slice(0, 100),
      });
    });
}

async function publish(responses = [], persist = true) {
  const view = JSON.parse(replica.view());
  if (view.rejected) throw Error("Edit rejected");
  if (persist) {
    // A single encrypted object covers the committed mirror, writer clock and pending
    // batches, including a crash between server acknowledgement and the local echo.
    await journal.saveCommittedCheckpointAtomic(
      scope,
      view.lsn,
      { epoch: 1, saved: replica.snapshot() },
      id,
    );
  }
  if (socket?.readyState === WebSocket.OPEN) {
    for (const frame of [...responses, ...JSON.parse(replica.flush())])
      socket.send(Uint8Array.from(frame));
  }
  postMessage({
    ...view,
    revision,
    connected: socket?.readyState === WebSocket.OPEN,
    storage: journal.localSaveStatus().code,
  });
}

// Network hints can be stale or missing after an offline reload. Probe the
// actual room independently, including when a failed socket never fires close.
function retryLater() {
  clearTimeout(retry);
  retry = setTimeout(() => enqueue(connect), delay);
  delay = Math.min(4000, delay * 2);
}
async function disconnect(ws) {
  if (!ws || socket !== ws) return;
  clearTimeout(handshake);
  socket = null;
  ws.close();
  replica.disconnect();
  await publish([], false);
  retryLater();
}
function connect() {
  clearTimeout(retry);
  if (socket || stopped) return;
  const ws = (socket = new WebSocket(
    "ws://" + location.host + "/" + ticket,
    "maktab.collab.v1",
  ));
  handshake = setTimeout(() => enqueue(() => disconnect(ws)), 4000);
  ws.binaryType = "arraybuffer";
  ws.onopen = () =>
    enqueue(() => {
      if (socket === ws && ws.readyState === 1) ws.send(replica.hello());
    });
  ws.onmessage = (e) =>
    enqueue(async () => {
      if (socket !== ws) return;
      clearTimeout(handshake);
      delay = 500;
      const replies = JSON.parse(
        replica.receive(new Uint8Array(e.data), performance.now()),
      );
      const cursor = replica.take_cursor();
      if (cursor !== undefined) postMessage({ cursor, revision });
      else await publish(replies);
    });
  ws.onerror = ws.onclose = () => enqueue(() => disconnect(ws));
}

// A second keystroke can arrive before the first has its CRDT IDs. Resolve
// temporary IDs in worker order and retire them after the UI acknowledges.
const pendingIds = new Map();
function edit({ ids, from, to, text, inserted, seq }) {
  const current = JSON.parse(replica.view()).ids;
  const positions = new Map(current.map((id, i) => [id, i]));
  const base = ids.map((id) => pendingIds.get(id) ?? id);
  const pos = boundary(base, from, positions, current.length);
  const selected = new Set(base.slice(from, to));
  const ranges = [];
  for (const [i, id] of current.entries()) {
    if (!selected.has(id)) continue;
    const last = ranges.at(-1);
    if (last && last[0] + last[1] === i) last[1]++;
    else ranges.push([i, 1]);
  }
  // Delete only selected IDs. A collaborator may have inserted between them.
  replica.edit(pos, JSON.stringify(ranges), text);
  const assigned = JSON.parse(replica.view()).ids.slice(
    pos,
    pos + inserted.length,
  );
  inserted.forEach((id, i) => pendingIds.set(id, assigned[i]));
  postMessage({ inserted, assigned });
  revision = seq;
}

onmessage = ({ data: m }) =>
  enqueue(async () => {
    if (m.kind === "retire") {
      for (const id of m.ids) pendingIds.delete(id);
      return;
    }
    if (m.kind === "open") {
      ({ id, ticket } = m);
      await init();
      scope = { accountId: String(id), region: "me-ksa", docId: "shared-note" };
      journal = await BrowserIndexedDbOpfsJournal.open(m.key);
      await journal.acquireWriterLease(scope, crypto.randomUUID(), id);
      const state = await journal.loadDoc(scope);
      replica = new Replica(id, state?.committedCheckpoint?.saved ?? "");
      await publish([], false);
      if (m.online) connect();
      else retryLater();
    } else if (m.kind === "cursor") {
      if (socket?.readyState === 1 && revision === m.seq) {
        const frame = replica.cursor(m.offset);
        if (frame) socket.send(frame);
      }
    } else if (m.kind === "online") {
      if (!m.value) await disconnect(socket);
      else {
        if (socket && socket.readyState !== WebSocket.OPEN)
          await disconnect(socket);
        connect();
      }
    } else {
      if (m.kind === "undo") {
        replica.undo();
        revision = m.seq;
      } else edit(m);
      await publish();
    }
  });
