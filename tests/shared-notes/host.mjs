// Test-only loopback host. No production route, credentials or external services.
import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { readFileSync } from "node:fs";
import { randomBytes } from "node:crypto";
import { WebSocketServer } from "ws";

export async function host({ failWrites = 0 } = {}) {
  if (process.env.MAKTAB_LOCAL_SHARED !== "1")
    throw Error("Local sharing is disabled");
  const room = spawn("target/debug/examples/shared_room", [], {
    windowsHide: true,
    stdio: ["pipe", "pipe", "inherit"],
  });
  await once(room, "spawn");
  const sockets = new Map();
  const latency = new Map();
  const silent = new WeakMap();
  const connections = new Map();
  const blocked = new Set();
  let blockHttp = false;
  const tickets = new Map(
    [2, 3].map((id) => [randomBytes(24).toString("hex"), id]),
  );
  const base = "target/shared-notes/";
  const assets = new Map([
    ["/assets/style.css", "crates/maktab-web/style.css"],
    ["/alexandria.woff2", "crates/maktab-web/fonts/alexandria.woff2"],
    ["/journal.mjs", "crates/maktab-wasm/js/collab_journal.mjs"],
    ...["shell.js", "shell_bg.wasm", "replica.js", "replica_bg.wasm"].map(
      (n) => ["/" + n, base + n],
    ),
    ...["open.mjs", "worker.mjs", "cursor.mjs", "ranges.mjs", "offline.js"].map(
      (n) => ["/" + n, "tests/shared-notes/" + n],
    ),
  ]);
  const html = readFileSync("crates/maktab-web/index.html", "utf8")
    .replace("/assets/launcher.js", "/open.mjs")
    .replace(
      "</head>",
      `<style>@font-face{font-family:Alexandria;src:url(/alexandria.woff2) format("woff2");font-weight:100 900}</style></head>`,
    );
  const mime = {
    js: "text/javascript",
    mjs: "text/javascript",
    wasm: "application/wasm",
    css: "text/css",
    woff2: "font/woff2",
  };
  const server = createServer((req, res) => {
    if (blockHttp) return req.socket.destroy();
    if (req.headers.host !== address || req.method !== "GET")
      return res.writeHead(403).end();
    if (req.url === "/")
      return res
        .writeHead(200, { "Content-Type": "text/html; charset=utf-8" })
        .end(html);
    if (req.url === "/journal.mjs" && failWrites) {
      // Only the second test writer fails, and only with an actual pending
      // edit. Use the real journal fault just before its IDB transaction.
      const hook = `
        let failures=${Number(failWrites)};
        const proto=BrowserIndexedDbOpfsJournal.prototype;
        const save=proto.saveCommittedCheckpointAtomic;
        proto.saveCommittedCheckpointAtomic=function(scope,lsn,cp,peer){
          if(scope.accountId==="3" && failures && JSON.parse(cp.saved).outbox.length) {
            failures--;
            this.failNextIdbCommit=true;
          }
          return save.call(this,scope,lsn,cp,peer);
        };
      `;
      return res
        .writeHead(200, { "Content-Type": mime.mjs })
        .end(readFileSync(assets.get(req.url), "utf8") + hook);
    }
    if (!assets.has(req.url)) return res.writeHead(404).end();
    res
      .writeHead(200, { "Content-Type": mime[req.url.split(".").pop()] })
      .end(readFileSync(assets.get(req.url)));
  });
  const ws = new WebSocketServer({
    noServer: true,
    maxPayload: 1024 * 1024 + 36,
    handleProtocols: (protocols) =>
      protocols.has("maktab.collab.v1") && "maktab.collab.v1",
  });
  const send = (id, kind, bytes = []) =>
    room.stdin.write(JSON.stringify([id, kind, bytes]) + "\n");
  server.on("upgrade", (req, net, head) => {
    const id = tickets.get(req.url.slice(1));
    if (
      !id ||
      blocked.has(id) ||
      req.headers.origin !== origin ||
      req.headers.host !== address ||
      req.headers["sec-websocket-protocol"] !== "maktab.collab.v1"
    )
      return net.destroy();
    ws.handleUpgrade(req, net, head, (socket) => {
      sockets.get(id)?.terminate();
      sockets.set(id, socket);
      connections.set(id, (connections.get(id) ?? 0) + 1);
      send(id, "open");
      let timer;
      const held = [];
      socket.on("message", (bytes, binary) => {
        if (!binary || sockets.get(id) !== socket) return socket.close();
        if (silent.get(socket) === "both") return;
        // Delay the OFFER (kind 3) and everything following it in order.
        if (timer || (latency.has(id) && bytes[3] === 3)) {
          held.push(Array.from(bytes));
          timer ??= setTimeout(() => {
            timer = undefined;
            if (sockets.get(id) === socket)
              for (const frame of held.splice(0)) send(id, "frame", frame);
          }, latency.get(id));
          return;
        }
        send(id, "frame", Array.from(bytes));
      });
      socket.on("close", () => {
        clearTimeout(timer);
        if (sockets.get(id) === socket) {
          sockets.delete(id);
          send(id, "close");
        }
      });
      socket.on("error", () => socket.terminate());
    });
  });
  createInterface({ input: room.stdout }).on("line", (line) => {
    const [id, bytes] = JSON.parse(line);
    const socket = sockets.get(id);
    if (socket?.readyState === 1 && !silent.has(socket)) {
      if (bytes) socket.send(Buffer.from(bytes));
      else socket.close();
    }
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const address = "127.0.0.1:" + server.address().port;
  const origin = "http://" + address;
  return {
    origin,
    links: [...tickets].map(
      ([ticket, id]) => origin + "/#" + id + "/" + ticket,
    ),
    delayOffers(id, ms) {
      latency.set(id, ms);
    },
    silence(id, mode) {
      silent.set(sockets.get(id), mode);
    },
    connections(id) {
      return connections.get(id) ?? 0;
    },
    partition(id) {
      blocked.add(id);
      sockets.get(id)?.terminate();
    },
    blockAssets() {
      blockHttp = true;
    },
    reconnect(id) {
      blocked.delete(id);
      blockHttp = false;
    },
    async close() {
      for (const socket of sockets.values()) socket.terminate();
      sockets.clear();
      server.closeAllConnections();
      server.close();
      ws.close();
      const exited =
        room.exitCode === null ? once(room, "exit") : Promise.resolve();
      room.stdin.end();
      await exited;
    },
  };
}
