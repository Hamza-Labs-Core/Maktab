// This module is only requested after a local recovery file is chosen.
const formats = {
  md: ["nosos", "md"], tsv: ["jadawel", "tsv"], xfdf: ["wathaeq", "xfdf"],
  vsdx: ["rosoom", "vsdx"], odg: ["rosoom", "odg"], fodg: ["rosoom", "fodg"],
  blank: ["nosos", "docx"], plain_text: ["nosos", "txt"], docx: ["nosos", "docx"], odt: ["nosos", "odt"],
  csv: ["jadawel", "csv"], xlsx: ["jadawel", "xlsx"], ods: ["jadawel", "ods"],
  pptx: ["shara2e7", "pptx"], odp: ["shara2e7", "odp"], pdf: ["wathaeq", "pdf"],
  svg: ["rosoom", "svg"], maktab_diagram: ["rosoom", "mktb"], drawio: ["rosoom", "drawio"],
};
const size = n => Number.isSafeInteger(n) && n >= 0;

export function unpack(bytes) {
  const split = bytes.subarray(0, 4096).indexOf(10);
  if (split < 0) throw Error("header");
  const h = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes.subarray(0, split)));
  const offset = split + 1 + h.originalBytes;
  if (![1, 2].includes(h.version) || typeof h.format !== "string" || !Object.hasOwn(formats, h.format) ||
      !size(h.originalBytes) || offset > bytes.length) throw Error("source");
  const [app, ext] = formats[h.format];
  const data = { app, ext, original: bytes.slice(split + 1, offset), worker: h.worker, rtl: h.rtl === true };
  if (h.version === 1) {
    if (size(h.draftBytes) && offset + h.draftBytes === bytes.length) data.draft = bytes.slice(offset);
  } else {
    data.count = size(h.acknowledged) && size(h.pending) ? h.acknowledged + h.pending : -1;
    data.operations = bytes.slice(offset);
  }
  return data;
}

function replay(path, data) {
  return new Promise((resolve, reject) => {
    const worker = new Worker(path, { type: "module" });
    const finish = result => {
      clearTimeout(timer);
      worker.terminate();
      if (result?.result instanceof ArrayBuffer) resolve(result);
      else reject(Error("replay"));
    };
    const timer = setTimeout(finish, 30000);
    worker.onerror = () => finish();
    worker.onmessage = ({ data: reply }) => {
      if (reply.booted) worker.postMessage({ recover: data.ext, rtl: data.rtl,
        original: data.original.buffer, operations: data.operations.buffer });
      else finish(reply);
    };
  });
}

/** The document as it was last, from the original and the edits after it. `partial`: not all of them. */
export async function restore(data) {
  const manifest = JSON.parse(globalThis.maktabManifest.json);
  const current = manifest.workers[data.app];
  // A bundle must never choose arbitrary script URLs, even on our origin.
  const pinned = typeof data.worker === "string" && data.worker.startsWith("/assets/worker-" + data.app + ".")
    && /^\/assets\/worker-[a-z0-9]+\.[a-f0-9]{12}\.js$/.test(data.worker)
    && Object.hasOwn(manifest.assets, data.worker);
  let result = data.draft, partial = !result;
  if (data.operations && data.count >= 0) {
    try {
      const reply = await replay(pinned ? data.worker : current, data);
      result = reply.result;
      partial = reply.applied !== data.count;
    } catch { /* The original remains available even after a worker trap. */ }
  }
  return { result, partial };
}

export async function recover(file) {
  const data = unpack(new Uint8Array(await file.arrayBuffer()));
  const { result, partial } = await restore(data);
  const ar = document.documentElement.lang === "ar";
  const dialog = document.createElement("dialog");
  const note = document.createElement("p");
  note.textContent = !result ? (ar ? "تعذّر استعادة التعديلات. يمكنك حفظ الأصل." : "Recovery failed. You can save the original.")
    : partial ? (ar ? "استُعيدت التعديلات حتى أول خطأ فقط." : "Recovered edits up to the first error.")
    : (ar ? "افتح النسخة المستعادة واحفظها كملف جديد." : "Open the recovered document and save it as a new file.");
  dialog.append(note);
  if (data.original.length) {
    const link = document.createElement("a");
    link.href = URL.createObjectURL(new Blob([data.original]));
    link.download = "original." + data.ext;
    link.textContent = ar ? "حفظ الأصل" : "Save original";
    dialog.append(link);
    dialog.addEventListener("close", () => URL.revokeObjectURL(link.href));
  }
  const open = document.createElement("button");
  open.className = "btn";
  open.textContent = ar ? "فتح النسخة المستعادة" : "Open recovered copy";
  open.disabled = !result;
  open.onclick = () => dialog.close("open");
  const cancel = document.createElement("button");
  cancel.className = "btn";
  cancel.textContent = ar ? "إلغاء" : "Cancel";
  cancel.onclick = () => dialog.close();
  dialog.append(open, cancel);
  document.body.append(dialog);
  const done = new Promise(resolve => dialog.onclose = resolve);
  dialog.showModal();
  await done;
  dialog.remove();
  if (dialog.returnValue !== "open") throw new DOMException("Cancelled", "AbortError");
  return new File([result], "recovered." + data.ext);
}
