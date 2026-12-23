import init from "./shell.js";
await init();
const link = /^#([23])\/([a-f0-9]{48})$/.exec(location.hash);
if (link && location.hostname === "127.0.0.1")
  await openNote(+link[1], link[2]);

async function openNote(id, ticket) {
  const filename = "Notes from the coast.txt";
  const files = new DataTransfer();
  files.items.add(new File([""], filename, { type: "text/plain" }));
  const inputFile = document.querySelector("#fileInput");
  inputFile.files = files.files;
  await new Promise((resolve) => {
    const observer = new MutationObserver(() => {
      if (document.querySelector("#docFilename")?.textContent === filename) {
        observer.disconnect();
        resolve();
      }
    });
    observer.observe(document.body, {
      subtree: true,
      characterData: true,
      childList: true,
    });
    inputFile.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await new Promise((resolve) => requestAnimationFrame(resolve));
  const area = document.querySelector("#editorSurface");
  if (!area || area.hidden || area.readOnly)
    throw Error("Plain note is unavailable");
  // This plain-text view has no separate engine preview or local-file status.
  const sharedStyle = document.createElement("style");
  sharedStyle.textContent = `
    #editorSurface { resize:none; min-height:0; unicode-bidi:plaintext; text-align:start; border-radius:0; }
    #enginePanel, .editor-footer-bar, .document-status > :not(#sharedStatus), #modeChip, #tbSaved { display:none !important; }
    .document-status { min-height:32px; }
    #editorView > div:has(> #editorSurface) { display:flex; flex-direction:column; flex:1; min-height:0; }
  `;
  document.head.append(sharedStyle);
  area.dir = "auto";
  const status = document.createElement("span");
  status.className = "editor-meta";
  status.id = "sharedStatus";
  status.setAttribute("role", "status");
  document.querySelector(".document-status").prepend(status);
  const labels = {
    opening: ["Opening shared note…", "جارٍ فتح الملاحظة المشتركة…"],
    syncing: ["Syncing…", "جارٍ المزامنة…"],
    synced: ["Shared · Synced", "مشترك · تمت المزامنة"],
    offline: [
      "Offline · Kept in this browser",
      "دون اتصال · محفوظ في هذا المتصفح",
    ],
    saving: ["Saving changes…", "جارٍ حفظ التغييرات…"],
    error: [
      "Changes may be unsaved. Keep this tab open.",
      "قد لا تكون التغييرات محفوظة. أبقِ علامة التبويب مفتوحة.",
    ],
  };
  function show(state) {
    status.dataset.state = state;
    status.textContent =
      labels[state][document.documentElement.lang === "ar" ? 1 : 0];
  }
  new MutationObserver(() => show(status.dataset.state)).observe(
    document.documentElement,
    { attributes: true, attributeFilter: ["lang"] },
  );
  show("opening");
  area.disabled = true;
  // Only the local shared URL opts into an offline shell and the separate worker.
  await navigator.serviceWorker.register("/offline.js");
  await navigator.serviceWorker.ready;
  const worker = new Worker("/worker.mjs", { type: "module" });
  // A disposable per-tab key survives reload for this local fixture only.
  const keyId = "note-key-" + id;
  if (!sessionStorage.getItem(keyId)) {
    sessionStorage.setItem(
      keyId,
      JSON.stringify(Array.from(crypto.getRandomValues(new Uint8Array(32)))),
    );
  }
  const key = Uint8Array.from(JSON.parse(sessionStorage.getItem(keyId)));
  let previous = "",
    seq = 0,
    remote = false,
    composing = false,
    latest = null,
    failed = false;
  const send = (message) => worker.postMessage(message);
  const { remoteCursor } = await import("./cursor.mjs");
  const drawCursor = remoteCursor(area, 5 - id);
  let frame, expire;
  function shareCursor() {
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(() => {
      if (status.dataset.state === "synced" && !composing && !failed)
        send({ kind: "cursor", offset: area.selectionEnd, seq });
    });
  }
  for (const event of [
    "selectionchange",
    "select",
    "keyup",
    "pointerup",
    "focus",
  ])
    area.addEventListener(event, shareCursor);
  function fail() {
    failed = true;
    area.readOnly = true;
    show("error");
  }
  function update(view) {
    if (!area.isConnected || failed || view.revision !== seq || composing)
      return;
    if (view.text !== null) {
      area.disabled = false;
      if (view.text !== area.value) {
        const caret = area.selectionStart;
        const atEnd = caret === area.value.length;
        previous = view.text;
        remote = true;
        area.value = previous;
        area.dispatchEvent(new Event("input", { bubbles: true }));
        remote = false;
        const pos = atEnd ? previous.length : Math.min(caret, previous.length);
        area.setSelectionRange(pos, pos);
      }
    }
    if (!view.connected || status.dataset.lsn !== String(view.lsn))
      drawCursor(null);
    status.dataset.lsn = String(view.lsn);
    if (view.connected && view.synced) shareCursor();
    status.dataset.pending = String(view.pending);
    show(
      !view.connected
        ? "offline"
        : view.text !== null && view.synced
          ? "synced"
          : "syncing",
    );
  }
  worker.onmessage = ({ data }) => {
    if (data.cursor !== undefined) {
      if (data.revision === seq && status.dataset.state === "synced") {
        drawCursor(data.cursor);
        clearTimeout(expire);
        expire = setTimeout(() => drawCursor(null), 15000);
      }
      return;
    }
    if (data.error) {
      console.error("Local journal failure", data.reason);
      fail();
      return;
    }
    latest = data;
    update(data);
  };
  worker.onerror = fail;
  function input() {
    if (remote || composing || failed || area.value === previous) return;
    const base = previous,
      old = Array.from(base),
      next = Array.from(area.value);
    let pos = 0,
      end = 0;
    while (pos < Math.min(old.length, next.length) && old[pos] === next[pos])
      pos++;
    while (
      end < Math.min(old.length, next.length) - pos &&
      old.at(-end - 1) === next.at(-end - 1)
    )
      end++;
    previous = area.value;
    show("saving");
    send({
      kind: "edit",
      base,
      pos,
      len: old.length - pos - end,
      text: next.slice(pos, next.length - end).join(""),
      seq: ++seq,
    });
  }
  area.addEventListener("compositionstart", () => {
    composing = true;
  });
  area.addEventListener("compositionend", () => {
    composing = false;
    input();
    if (latest) update(latest);
  });
  area.addEventListener("input", input);
  function undo(event) {
    event.preventDefault();
    event.stopImmediatePropagation();
    if (!composing && !failed) {
      show("saving");
      send({ kind: "undo", seq: ++seq });
    }
  }
  window.addEventListener(
    "keydown",
    (event) => {
      if (
        event.target === area &&
        (event.ctrlKey || event.metaKey) &&
        event.key.toLowerCase() === "z"
      )
        undo(event);
    },
    true,
  );
  area.addEventListener("beforeinput", (event) => {
    if (event.inputType === "historyUndo") undo(event);
  });
  // The shell owns Save, locale and appearance. Never attach this replica to a replacement file.
  new MutationObserver((_, observer) => {
    if (
      !area.isConnected ||
      document.querySelector("#docFilename")?.textContent !== filename
    ) {
      drawCursor(null);
      worker.terminate();
      sharedStyle.remove();
      status.remove();
      observer.disconnect();
    }
  }).observe(document.querySelector("#docFilename"), {
    subtree: true,
    childList: true,
    characterData: true,
  });
  for (const type of ["online", "offline"])
    addEventListener(type, () =>
      send({ kind: "online", value: navigator.onLine }),
    );
  addEventListener("pagehide", () => worker.terminate(), { once: true });
  send({ kind: "open", id, ticket, online: navigator.onLine, key });
}
