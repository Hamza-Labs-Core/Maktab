/**
 * Shared pieces of the Nosos in-place editing browser tests: synthetic DOCX packages,
 * the staged gateway behind a local transport, and helpers for the caret overlay.
 */

import assert from "node:assert/strict";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { type TestContext } from "node:test";
import { crc32, gzipSync, inflateRawSync } from "node:zlib";
import { type Browser, type Page } from "playwright";
import { CANONICAL_HOST, handleRequest } from "../../workers/edge-gateway/src/index.ts";

const dir = "workers/edge-gateway/public";
const manifest = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
const trapSource = readFileSync(new URL("./fixtures/trap-on-demand.mjs", import.meta.url), "utf8");
/** Where the fonts of every document come from. */
export const fontPack: string = manifest.packs[0].path;
export const fixture = JSON.parse(readFileSync(new URL("./fixtures/nosos-bidi.json", import.meta.url), "utf8"));
export const locales = {
  en: JSON.parse(readFileSync("crates/maktab-web/locales/en.json", "utf8")),
  ar: JSON.parse(readFileSync("crates/maktab-web/locales/ar.json", "utf8")),
};
export const sentinel = "TOP_SECRET_DOCUMENT_BODY_VAULT_KEY_XYZ";
export const docxType = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

/** A ZIP archive of stored entries. */
export function zip(entries: [string, Buffer][]): Buffer {
  const parts: Buffer[] = [];
  const directory: Buffer[] = [];
  let offset = 0;
  for (const [name, data] of entries) {
    const file = Buffer.from(name);
    const fields = Buffer.alloc(26);
    fields.writeUInt16LE(20, 0); // version needed
    fields.writeUInt32LE(crc32(data), 10);
    fields.writeUInt32LE(data.length, 14);
    fields.writeUInt32LE(data.length, 18);
    fields.writeUInt16LE(file.length, 22);
    const local = Buffer.concat([Buffer.from("PK\x03\x04", "latin1"), fields, file, data]);
    // Comment length, disk, internal and external attributes, then the entry offset.
    const tail = Buffer.alloc(14);
    tail.writeUInt32LE(offset, 10);
    directory.push(Buffer.concat([Buffer.from("PK\x01\x02\x14\x00", "latin1"), fields, tail, file]));
    parts.push(local);
    offset += local.length;
  }
  const central = Buffer.concat(directory);
  const end = Buffer.alloc(22);
  end.write("PK\x05\x06", 0, "latin1");
  end.writeUInt16LE(entries.length, 8);
  end.writeUInt16LE(entries.length, 10);
  end.writeUInt32LE(central.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...parts, central, end]);
}

/** The entries of a ZIP archive, stored or deflated, by name. */
export function unzip(archive: Buffer): Map<string, Buffer> {
  let end = archive.length - 22;
  while (end >= 0 && archive.readUInt32LE(end) !== 0x06054b50) end--;
  assert.ok(end >= 0, "not a ZIP archive");
  const entries = new Map<string, Buffer>();
  let at = archive.readUInt32LE(end + 16);
  for (let index = archive.readUInt16LE(end + 10); index > 0; index--) {
    assert.equal(archive.readUInt32LE(at), 0x02014b50);
    const method = archive.readUInt16LE(at + 10);
    const size = archive.readUInt32LE(at + 20);
    const nameLength = archive.readUInt16LE(at + 28);
    const local = archive.readUInt32LE(at + 42);
    const name = archive.toString("utf8", at + 46, at + 46 + nameLength);
    const data = local + 30 + archive.readUInt16LE(local + 26) + archive.readUInt16LE(local + 28);
    const raw = archive.subarray(data, data + size);
    entries.set(name, method === 0 ? Buffer.from(raw) : inflateRawSync(raw));
    at += 46 + nameLength + archive.readUInt16LE(at + 30) + archive.readUInt16LE(at + 32);
  }
  return entries;
}

/** The main part of a DOCX package, as text. */
export function documentXml(archive: Buffer): string {
  const part = unzip(archive).get("word/document.xml");
  assert.ok(part, "the package has a main document part");
  return part.toString("utf8");
}

/** The text of a main document part, without what only describes it. */
export const textOf = (xml: string) =>
  [...xml.matchAll(/<w:t(?: [^<>]*)?>([^<]*)<\/w:t>/g)].map(match => match[1]).join("");

const escapeXml = (text: string) => text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

export function paragraph(text: string, rtl = false) {
  const [ppr, rpr] = rtl ? ["<w:pPr><w:bidi/></w:pPr>", "<w:rPr><w:rtl/></w:rPr>"] : ["", ""];
  return `<w:p>${ppr}<w:r>${rpr}<w:t xml:space="preserve">${escapeXml(text)}</w:t></w:r></w:p>`;
}

/** A DOCX package around the given body XML. */
export function docx(body: string): Buffer {
  const document = '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>' +
    '<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">' +
    `<w:body>${body}</w:body></w:document>`;
  const types = '<?xml version="1.0" encoding="UTF-8"?>' +
    '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">' +
    '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>' +
    '<Default Extension="xml" ContentType="application/xml"/>' +
    '<Override PartName="/word/document.xml" ContentType="' + docxType + '.main+xml"/>' +
    "</Types>";
  const rels = '<?xml version="1.0" encoding="UTF-8"?>' +
    '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
    '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>' +
    "</Relationships>";
  return zip([
    ["[Content_Types].xml", Buffer.from(types)],
    ["_rels/.rels", Buffer.from(rels)],
    ["word/document.xml", Buffer.from(document)],
  ]);
}

/** Two pages: a mixed Arabic paragraph, a Latin one, then enough lines to pass a page. */
export function twoPages(): Buffer {
  let body = paragraph(fixture.mixedLine, true) + paragraph(fixture.latinLine);
  for (let index = 0; index < 70; index++) body += paragraph(`Line ${sentinel} ${index}`);
  return docx(body);
}

/** A paragraph with a tracked insertion and deletion, which stay in the file. */
export function trackedChanges(): Buffer {
  const mark = 'w:author="a" w:date="2026-01-01T00:00:00Z"';
  return docx(paragraph("First") +
    "<w:p><w:r><w:t>kept </w:t></w:r>" +
    `<w:ins w:id="1" ${mark}><w:r><w:t>inserted</w:t></w:r></w:ins>` +
    `<w:del w:id="2" ${mark}><w:r><w:delText>deleted</w:delText></w:r></w:del></w:p>`);
}

export const odtFilename = "report.odt";

/** An OpenDocument text, which is only read. */
export function openDocument(): Buffer {
  return zip([
    ["mimetype", Buffer.from("application/vnd.oasis.opendocument.text")],
    ["styles.xml", Buffer.from("<document-styles/>")],
    ["content.xml", Buffer.from("<document-content><body><text><p>First</p><p>Second</p></text></body></document-content>")],
  ]);
}

const odf = (name: string) => `xmlns:${name}="urn:oasis:names:tc:opendocument:xmlns:${name}:1.0"`;

/** An OpenDocument text that is a whole package, which is edited. */
export function odt(lines: string[]): Buffer {
  const head = '<?xml version="1.0" encoding="UTF-8"?>';
  const spaces = `${["office", "text", "style"].map(odf).join(" ")} office:version="1.3"`;
  const type = "application/vnd.oasis.opendocument.text";
  const entry = (path: string, media: string) =>
    `<manifest:file-entry manifest:full-path="${path}" manifest:media-type="${media}"/>`;
  return zip([
    ["mimetype", Buffer.from(type)],
    ["META-INF/manifest.xml", Buffer.from(`${head}<manifest:manifest ${odf("manifest")} manifest:version="1.3">` +
      entry("/", type) + entry("content.xml", "text/xml") + entry("styles.xml", "text/xml") + "</manifest:manifest>")],
    ["styles.xml", Buffer.from(`${head}<office:document-styles ${spaces}/>`)],
    ["content.xml", Buffer.from(`${head}<office:document-content ${spaces}><office:body><office:text>` +
      lines.map(line => `<text:p>${escapeXml(line)}</text:p>`).join("") +
      "</office:text></office:body></office:document-content>")],
  ]);
}

/**
 * The staged gateway behind a local transport. Each name in `traps` is given to one
 * worker generation, in order: posting to that channel makes that worker trap.
 */
export async function serve(t: TestContext) {
  const state = { traps: [] as string[] };
  const server = createServer(async (req, res) => {
    let injected = false;
    const response = await handleRequest(new Request("https://" + CANONICAL_HOST + req.url!, { method: req.method }), {
      ASSETS: { async fetch(request) {
        const asset = new URL(request.url).pathname;
        let raw = readFileSync(join(dir, asset));
        if (asset === manifest.workers.nosos && state.traps.length) {
          injected = true;
          raw = Buffer.concat([raw, Buffer.from("\n" + trapSource.replace("__TRAP_CHANNEL__", state.traps.shift()!))]);
        }
        if (asset.endsWith(".woff2") || asset.endsWith(".bin")) return new Response(raw);
        return new Response(gzipSync(raw, { level: 9 }), { headers: { "content-encoding": "gzip" } });
      } },
    });
    const headers = Object.fromEntries(response.headers);
    // An injected script must not be reused for the next worker generation.
    if (injected) headers["cache-control"] = "no-store";
    res.writeHead(response.status, headers);
    res.end(Buffer.from(await response.arrayBuffer()));
  });
  server.listen(0, "127.0.0.1");
  t.after(() => server.close());
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  return { origin: "http://127.0.0.1:" + address.port, state };
}

/** Make the worker that was given this channel trap. */
export function trap(page: Page, channel: string) {
  return page.evaluate(name => new BroadcastChannel(name).postMessage(1), channel);
}

/** Make it trap once the next edit is in, before it says where the caret is then. */
export function trapAfterEdit(page: Page, channel: string) {
  return page.evaluate(name => new BroadcastChannel(name).postMessage("applied"), channel);
}

export async function open(browser: Browser, origin: string) {
  const context = await browser.newContext({
    locale: "en-US", viewport: { width: 1440, height: 1100 }, reducedMotion: "reduce", acceptDownloads: true,
  });
  const page = await context.newPage();
  const log: string[] = [];
  page.on("console", msg => log.push(msg.text()));
  await page.goto(origin);
  await page.locator("#btnOpenMain").waitFor();
  return { page, log };
}

const panel = (attrs: Record<string, string>) => "#enginePanel" +
  Object.entries(attrs).map(([name, value]) => `[data-engine-${name}="${value}"]`).join("");

export async function openFile(page: Page, name: string, buffer: Buffer) {
  await page.locator("#fileInput").setInputFiles({ name, mimeType: docxType, buffer });
  await page.locator("#editorView.active").waitFor();
}

export async function closeDocument(page: Page) {
  await page.locator("#btnCloseDoc").click();
  await page.locator("#btnOpenTop:focus").waitFor();
}

/**
 * Close a document that was edited and saved as a download. The browser may not have kept that,
 * so the page asks first, with the keyboard on the way back. Then the keyboard goes to Open.
 */
export async function discardDocument(page: Page) {
  const asks = page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"]');
  await page.locator("#btnCloseDoc").click();
  await asks.waitFor();
  await asks.locator("#btnStay:focus").waitFor();
  await asks.locator(".btn-primary").click();
  await asks.waitFor({ state: "detached" });
  await page.locator("#btnOpenTop:focus").waitFor();
}

export async function setLang(page: Page, lang: string) {
  if (await page.evaluate(() => document.documentElement.lang) !== lang) {
    await page.locator('#langToggle[data-lang="' + lang + '"]').click();
  }
  await page.waitForFunction(l => document.documentElement.lang === l, lang);
}

/** The engine is ready, has drawn, and edits the document in place. */
export async function rich(page: Page, attrs: Record<string, string> = {}) {
  await page.locator(panel({ status: "ready", rich: "true", ...attrs }) + ':not([data-engine-frames="0"])').waitFor();
}

/** The engine is ready and has drawn. */
export async function presented(page: Page, attrs: Record<string, string> = {}) {
  await page.locator(panel({ status: "ready", ...attrs }) + ':not([data-engine-frames="0"])').waitFor();
}

export const rev = async (page: Page) => Number(await page.locator("#enginePanel").getAttribute("data-engine-rev"));

export async function revIs(page: Page, wanted: number) {
  await page.locator(panel({ rev: String(wanted), status: "ready" })).waitFor();
}

export const overlay = (page: Page) => page.locator("#caretOverlay");

/** The overlay rests on this paragraph, with nothing on its way, holding `text`. */
export async function at(page: Page, block: number, text?: string) {
  await page.locator(`#caretOverlay[data-block="${block}"][aria-busy="false"]`).waitFor();
  if (text !== undefined) {
    await page.waitForFunction(
      wanted => (document.querySelector("#caretOverlay") as HTMLTextAreaElement).value === wanted, text);
  }
}

/** The page is used with fingers from now on, as on a phone, or with `false` with a mouse. */
export const fingers = (page: Page, are = true) => page.evaluate(matches => {
  const media = window.matchMedia.bind(window);
  window.matchMedia = query => query === "(pointer: coarse)" ? { matches } as MediaQueryList : media(query);
}, are);

/** Wait until a paragraph of the semantic mirror reads exactly `text`. */
export async function nodeIs(page: Page, block: number, text: string) {
  await page.waitForFunction(
    ([id, wanted]) => document.querySelector(id)?.textContent === wanted,
    ["#engine-node-" + block, text] as const,
  );
}

/** Select UTF-16 units of the overlay. `end` defaults to a caret at `start`. */
export function select(page: Page, start: number, end = start) {
  return overlay(page).evaluate(
    (el: HTMLTextAreaElement, [from, to]) => el.setSelectionRange(from, to), [start, end] as const);
}

export function selectEnd(page: Page) {
  return overlay(page).evaluate((el: HTMLTextAreaElement) => el.setSelectionRange(el.value.length, el.value.length));
}

export const selection = (page: Page) =>
  overlay(page).evaluate((el: HTMLTextAreaElement) => [el.selectionStart, el.selectionEnd]);

/** Save through the shell once the engine has written the current revision. */
export async function save(page: Page) {
  await page.locator(panel({ saved: "true" })).waitFor();
  await page.locator("#btnSaveTop:not([disabled])").waitFor();
  const [result] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
  assert.equal(await result.failure(), null);
  return { name: result.suggestedFilename(), bytes: readFileSync(await result.path()) };
}

export type Step =
  | { kind: "start" }
  | { kind: "end" }
  | { kind: "blur" }
  | { kind: "input"; value: string; inputType?: string; composing?: boolean };

/** Dispatch DOM events on the overlay, setting its value before each input. */
export function drive(page: Page, steps: Step[]) {
  return overlay(page).evaluate((el: HTMLTextAreaElement, list: Step[]) => {
    for (const step of list) {
      if (step.kind === "start") {
        el.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true, data: "" }));
      } else if (step.kind === "end") {
        el.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: "" }));
      } else if (step.kind === "blur") {
        el.dispatchEvent(new FocusEvent("blur"));
        el.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
      } else {
        el.value = step.value;
        el.dispatchEvent(new InputEvent("input", {
          bubbles: true, inputType: step.inputType ?? "insertText", isComposing: step.composing ?? false,
        }));
      }
    }
  }, steps);
}

/** Set the overlay value without an event, as an input method does before `compositionend`. */
export function setValue(page: Page, value: string) {
  return overlay(page).evaluate((el: HTMLTextAreaElement, v: string) => { el.value = v; }, value);
}

/** Where the caret is drawn, in the window. */
export async function caretBox(page: Page) {
  const box = await page.locator("#docCaret").boundingBox();
  assert.ok(box, "a caret is drawn");
  return box;
}

/**
 * Nothing is on its way, for this many milliseconds: no answer, no picture, however long one
 * takes, and the page does not move. The loop is in the page: `waitForFunction` takes the promise of an `async` function
 * for a yes and does not wait for what it says.
 */
export async function still(page: Page, time = 250) {
  await page.locator('#caretOverlay[aria-busy="false"]').waitFor();
  const moves = await page.evaluate(async time => {
    const seen = () => ["frames", "rev", "scroll"].map(name =>
      `${name} ${document.querySelector("#enginePanel")?.getAttribute("data-engine-" + name)}`)
      .concat(`painting ${document.querySelector("#engineCanvas")?.getAttribute("data-painting")}`)
      .concat(`busy ${document.querySelector("#caretOverlay")?.getAttribute("aria-busy")}`).join(", ");
    for (const end = performance.now() + 30_000; ;) {
      const before = seen();
      await new Promise(done => setTimeout(done, time));
      const now = seen();
      if (now === before && now.endsWith("painting false, busy false")) return "";
      if (performance.now() > end) return `${before}; then ${now}`;
    }
  }, time);
  assert.equal(moves, "", "it does not come to rest");
}

/**
 * Every message to the engine takes this many milliseconds from now on, one after the
 * other and in order. 0 ends it.
 */
export function slowWorker(page: Page, delay: number) {
  return page.evaluate(ms => {
    const w = window as unknown as { __worker?: { delay: number } };
    if (w.__worker) {
      w.__worker.delay = ms;
      return;
    }
    const state = { delay: ms };
    w.__worker = state;
    const post = Worker.prototype.postMessage as (...args: unknown[]) => void;
    let last = Promise.resolve();
    let waiting = 0;
    Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
      if (!state.delay && !waiting) return post.apply(this, args);
      waiting++;
      last = last.then(() => new Promise<void>(done => setTimeout(done, state.delay))).then(() => {
        waiting--;
        post.apply(this, args);
      });
    } as typeof Worker.prototype.postMessage;
  }, delay);
}

/** What the page shows, as an image. */
export const picture = (page: Page) =>
  page.locator("#engineCanvas").evaluate((el: HTMLCanvasElement) => el.toDataURL());

/** The paragraphs of the body, as assistive technology reads them. */
export const paragraphs = (page: Page) => page.locator("#engineSemantics > p").allTextContents();

export function table(rows: [string, boolean][][]): string {
  const cells = (row: [string, boolean][]) => row.map(([text, rtl]) =>
    `<w:tc><w:tcPr><w:tcW w:w="4000" w:type="dxa"/></w:tcPr>${paragraph(text, rtl)}</w:tc>`).join("");
  return '<w:tbl><w:tblPr><w:tblW w:w="8000" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="4000"/>' +
    `<w:gridCol w:w="4000"/></w:tblGrid>${rows.map(row => `<w:tr>${cells(row)}</w:tr>`).join("")}</w:tbl>`;
}
