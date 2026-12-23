import init, { Replica } from "./replica.js";
import { BrowserIndexedDbOpfsJournal } from "./journal.mjs";

let replica, journal, scope, socket, ticket, id;
let online = false,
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

function connect() {
  clearTimeout(retry);
  if (!online || socket || stopped) return;
  const ws = (socket = new WebSocket(
    "ws://" + location.host + "/" + ticket,
    "maktab.collab.v1",
  ));
  ws.binaryType = "arraybuffer";
  ws.onopen = () =>
    enqueue(() => {
      if (socket === ws && ws.readyState === 1) ws.send(replica.hello());
    });
  ws.onmessage = (e) =>
    enqueue(async () => {
      if (socket !== ws) return;
      const replies = JSON.parse(
        replica.receive(new Uint8Array(e.data), performance.now()),
      );
      const cursor = replica.take_cursor();
      if (cursor !== undefined) postMessage({ cursor, revision });
      else await publish(replies);
    });
  ws.onclose = () =>
    enqueue(async () => {
      if (socket !== ws) return;
      socket = null;
      replica.disconnect();
      await publish([], false);
      if (online) retry = setTimeout(connect, 750);
    });
}

// Rebase a queued keystroke across a remote insertion before the caret. Never
// apply a stale deletion to changed text.
function edit({ base, pos, len, text, seq }) {
  const current = JSON.parse(replica.view()).text;
  if (current !== base) {
    const before = Array.from(base),
      after = Array.from(current);
    let left = 0,
      right = 0;
    while (
      left < Math.min(before.length, after.length) &&
      before[left] === after[left]
    )
      left++;
    while (
      right < Math.min(before.length, after.length) - left &&
      before.at(-1 - right) === after.at(-1 - right)
    )
      right++;
    if (pos >= before.length - right) pos += after.length - before.length;
    else if (pos + len > left) throw Error("Concurrent replacement");
  }
  replica.edit(pos, len, text);
  revision = seq;
}
onmessage = ({ data: m }) =>
  enqueue(async () => {
    if (m.kind === "open") {
      ({ id, ticket, online } = m);
      await init();
      scope = { accountId: String(id), region: "me-ksa", docId: "shared-note" };
      journal = await BrowserIndexedDbOpfsJournal.open(m.key);
      await journal.acquireWriterLease(scope, crypto.randomUUID(), id);
      const state = await journal.loadDoc(scope);
      replica = new Replica(id, state?.committedCheckpoint?.saved ?? "");
      await publish([], false);
      connect();
    } else if (m.kind === "cursor") {
      if (socket?.readyState === 1 && revision === m.seq) {
        const frame = replica.cursor(m.offset);
        if (frame) socket.send(frame);
      }
    } else if (m.kind === "online") {
      online = m.value;
      if (online) connect();
      else socket?.close();
    } else {
      if (m.kind === "undo") {
        replica.undo();
        revision = m.seq;
      } else edit(m);
      await publish();
    }
  });
