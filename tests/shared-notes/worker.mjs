import { boundary } from "./ranges.mjs";
import init, { Replica } from "./replica.js";
import { BrowserIndexedDbOpfsJournal } from "./journal.mjs";

let replica, journal, scope, socket, ticket, id;
const initialCommitWait = 6000;
const maxCommitWait = 30000;
let commitWait = initialCommitWait;
let needsSave = false,
  heartbeat,
  pendingDeadline,
  handshake,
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
      clearInterval(heartbeat);
      socket?.close();
      postMessage({
        error: true,
        reason: String(error?.code ?? error?.message ?? error).slice(0, 100),
      });
    });
}

async function publish(responses = [], persist = true) {
  const view = JSON.parse(replica.view());
  if (view.rejected) commandError = true;
  if (persist) {
    // A single encrypted object covers the committed mirror, writer clock and pending
    // batches, including a crash between server acknowledgement and the local echo.
    try {
      await journal.saveCommittedCheckpointAtomic(
        scope,
        view.lsn,
        { epoch: 1, saved: replica.snapshot() },
        id,
      );
      needsSave = false;
    } catch {
      // The SDK already accepted the edit. Retry the snapshot, never the
      // edit itself. Do not advertise a local save or offer unsaved frames.
      needsSave = true;
      if (socket) await disconnect(socket);
      postMessage({ retryEdit: true });
      return;
    }
  }
  if (needsSave) return;
  // WELCOME proves connectivity, not delivery. Carry the longer wait across
  // reconnects until the outstanding batch is actually acknowledged.
  if (!view.pending) commitWait = initialCommitWait;
  if (socket?.readyState === WebSocket.OPEN) {
    const offers = JSON.parse(replica.flush());
    // A new batch can leave only after the previous batch has cleared.
    // Sustained typing with healthy acknowledgements must not reconnect.
    if (offers.length) pendingDeadline = performance.now() + commitWait;
    for (const frame of [...responses, ...offers])
      socket.send(Uint8Array.from(frame));
  }
  // Presence and pongs cannot acknowledge an edit. Keep the deadline
  // independent of incoming traffic and further typing.
  if (!view.pending || !socket) pendingDeadline = null;
  else pendingDeadline ??= performance.now() + commitWait;
  postMessage({
    ...view,
    commandError,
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
  clearInterval(heartbeat);
  pendingDeadline = null;
  socket = null;
  ws.close();
  replica.disconnect();
  await publish([], false);
  retryLater();
}
function connect() {
  clearTimeout(retry);
  if (socket || stopped || needsSave) return;
  const ws = (socket = new WebSocket(
    "ws://" + location.host + "/" + ticket,
    "maktab.collab.v1",
  ));
  handshake = setTimeout(() => enqueue(() => disconnect(ws)), 4000);
  ws.binaryType = "arraybuffer";
  ws.onopen = () =>
    enqueue(() => {
      if (socket !== ws || ws.readyState !== WebSocket.OPEN) return;
      ws.send(replica.hello());
      heartbeat = setInterval(
        () =>
          enqueue(async () => {
            if (socket !== ws) return;
            const now = performance.now();
            const overdue = pendingDeadline && now >= pendingDeadline;
            if (overdue) commitWait = Math.min(maxCommitWait, commitWait * 2);
            if (ws.readyState !== WebSocket.OPEN || overdue) {
              await disconnect(ws);
              return;
            }
            const frames = replica.heartbeat(now);
            if (frames == null) await disconnect(ws);
            else
              for (const frame of JSON.parse(frames))
                ws.send(Uint8Array.from(frame));
          }),
        1000,
      );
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
function edit({ ids, from, to, text, inserted }) {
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
}

// Keep failed edits in order and retain the optimistic text in the editor.
// A retry runs only commands that the SDK has not accepted yet.
let commandError = false;
const commands = [];
async function applyCommands() {
  commandError = false;
  while (commands.length) {
    const command = commands[0];
    try {
      if (command.kind === "undo") replica.undo();
      else edit(command);
    } catch {
      if (command.kind === "edit") {
        postMessage({ retryEdit: true });
        return;
      }
      commandError = true;
    }
    revision = command.seq;
    commands.shift();
    await publish();
    if (needsSave) return;
  }
}
onmessage = ({ data: m }) =>
  enqueue(async () => {
    if (m.kind === "retire") {
      // The UI has replaced these IDs, but commands sent before that
      // acknowledgement may still be waiting for a failed snapshot to save.
      // Materialize their references before releasing the mapping.
      for (const command of commands) {
        if (command.kind === "edit")
          command.ids = command.ids.map((id) => pendingIds.get(id) ?? id);
      }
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
        try {
          const frame = replica.cursor(m.offset);
          if (frame) socket.send(frame);
        } catch {
          // Presence is disposable and cannot invalidate a document edit.
          await disconnect(socket);
        }
      }
    } else if (m.kind === "online") {
      if (!m.value) await disconnect(socket);
      else {
        if (socket && socket.readyState !== WebSocket.OPEN)
          await disconnect(socket);
        connect();
      }
    } else {
      if (m.kind === "retry") {
        if (needsSave) {
          await publish();
          if (needsSave) return;
          connect();
        }
        await applyCommands();
      } else if (m.kind === "edit" || m.kind === "undo") {
        commands.push(m);
        if (commands.length === 1 && !needsSave) await applyCommands();
      }
    }
  });
