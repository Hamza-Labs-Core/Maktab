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
    blocked: [
      "Change not applied · Continue editing",
      "لم يُطبّق التغيير · يمكنك متابعة التحرير",
    ],
    retry: ["Unsaved edit · Retry", "تعديل غير محفوظ · إعادة المحاولة"],
    error: [
      "Changes may be unsaved. Keep this tab open.",
      "قد لا تكون التغييرات محفوظة. أبقِ علامة التبويب مفتوحة.",
    ],
  };
  const retryButton = document.createElement("button");
  retryButton.type = "button";
  retryButton.onclick = () => {
    show("saving");
    send({ kind: "retry" });
  };
  function show(state) {
    if (state === "retry") {
      status.dataset.state = state;
      retryButton.textContent =
        labels.retry[document.documentElement.lang === "ar" ? 1 : 0];
      status.replaceChildren(retryButton);
      return;
    }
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
  const { scalar, units, boundary, inputRange } = await import("./ranges.mjs");
  let ids = [],
    previous = "",
    seq = 0,
    remote = false,
    composing = false,
    latest = null,
    failed = false;
  // The shell tracks exports of local files. For this shared note a
  // durable browser checkpoint is enough to survive navigation, even offline.
  let savedRevision = 0,
    retryPending = false;
  function beforeLeave(event) {
    if (
      !area.isConnected ||
      document.querySelector("#docFilename")?.textContent !== filename
    )
      return;
    event.stopImmediatePropagation();
    if (failed || composing || retryPending || savedRevision !== seq) {
      event.preventDefault();
      event.returnValue = true;
    }
  }
  window.addEventListener("beforeunload", beforeLeave, true);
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
      if (view.text !== area.value || ids.some((id, i) => id !== view.ids[i])) {
        const {
          selectionStart: start,
          selectionEnd: end,
          selectionDirection: direction,
        } = area;
        const positions = new Map(view.ids.map((id, i) => [id, i]));
        const map = (offset, right) =>
          units(
            view.text,
            boundary(
              ids,
              scalar(previous, offset),
              positions,
              view.ids.length,
              right,
            ),
          );
        const left = map(start, true);
        const right = start === end ? left : Math.max(left, map(end, false));
        previous = view.text;
        remote = true;
        area.value = previous;
        area.dispatchEvent(new Event("input", { bubbles: true }));
        remote = false;
        area.setSelectionRange(left, right, direction);
      }
      ids = view.ids;
    }
    if (!view.connected || status.dataset.lsn !== String(view.lsn))
      drawCursor(null);
    status.dataset.lsn = String(view.lsn);
    if (view.connected && view.synced) shareCursor();
    status.dataset.pending = String(view.pending);
    show(
      view.commandError
        ? "blocked"
        : !view.connected
          ? "offline"
          : view.text !== null && view.synced
            ? "synced"
            : "syncing",
    );
  }
  worker.onmessage = ({ data }) => {
    if (data.inserted) {
      const map = new Map(data.inserted.map((id, i) => [id, data.assigned[i]]));
      ids = ids.map((id) => map.get(id) ?? id);
      send({ kind: "retire", ids: data.inserted });
      return;
    }
    if (data.cursor !== undefined) {
      if (data.revision === seq && status.dataset.state === "synced") {
        drawCursor(data.cursor);
        clearTimeout(expire);
        expire = setTimeout(() => drawCursor(null), 15000);
      }
      return;
    }
    if (data.retryEdit) {
      retryPending = true;
      show("retry");
      return;
    }
    if (data.error) {
      console.error("Local journal failure", data.reason);
      fail();
      return;
    }
    savedRevision = data.revision;
    if (savedRevision === seq) retryPending = false;
    latest = data;
    update(data);
  };
  worker.onerror = fail;
  let before;
  const selection = (type = "") => ({
    start: area.selectionStart,
    end: area.selectionEnd,
    type,
  });
  function input() {
    if (remote || composing || failed) return;
    const range = before;
    before = null;
    if (area.value === previous) return;
    if (!range) {
      fail();
      return;
    }
    let change;
    try {
      change = inputRange(previous, area.value, range, area.selectionStart);
    } catch {
      fail();
      return;
    }
    const { from, to, text } = change;
    const inserted = Array.from(text, (_, i) => "~" + (seq + 1) + ":" + i);
    send({ kind: "edit", ids, from, to, text, inserted, seq: ++seq });
    ids = [...ids.slice(0, from), ...inserted, ...ids.slice(to)];
    previous = area.value;
    if (status.dataset.state !== "retry") show("saving");
  }
  area.addEventListener("compositionstart", () => {
    before = selection("insertCompositionText");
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
    if (!composing && !failed && status.dataset.state !== "retry") {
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
    else if (!composing) before = selection(event.inputType);
  });
  // The shell owns Save, locale and appearance. Never attach this replica to a replacement file.
  new MutationObserver((_, observer) => {
    if (
      !area.isConnected ||
      document.querySelector("#docFilename")?.textContent !== filename
    ) {
      drawCursor(null);
      window.removeEventListener("beforeunload", beforeLeave, true);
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
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) send({ kind: "online", value: true });
  });
  addEventListener("pagehide", () => worker.terminate(), { once: true });
  send({ kind: "open", id, ticket, online: navigator.onLine, key });
}
