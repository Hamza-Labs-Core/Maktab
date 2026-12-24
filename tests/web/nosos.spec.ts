/**
 * S01-03 browser contract: the Nosos engine shows a real DOCX through the worker, and
 * the editing surface reconciles composition and input events, in all three engines.
 *
 * Runs against the staged release through the real edge gateway handler. Documents
 * are built here from synthetic text. Composition is driven with synthetic DOM events
 * in the orders browsers and input methods are known to produce.
 */

import assert from "node:assert/strict";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { test, type TestContext } from "node:test";
import { crc32, gzipSync } from "node:zlib";
import { chromium, firefox, webkit, type Browser, type Page } from "playwright";
import { CANONICAL_HOST, handleRequest } from "../../workers/edge-gateway/src/index.ts";

const dir = "workers/edge-gateway/public";
const fixture = JSON.parse(readFileSync(new URL("./fixtures/nosos-bidi.json", import.meta.url), "utf8"));
const sentinel = "TOP_SECRET_DOCUMENT_BODY_VAULT_KEY_XYZ";
const docxType = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

/** A ZIP archive of stored entries. */
function zip(entries: [string, Buffer][]): Buffer {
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

const escapeXml = (text: string) => text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

function paragraph(text: string, rtl = false) {
  const [ppr, rpr] = rtl ? ["<w:pPr><w:bidi/></w:pPr>", "<w:rPr><w:rtl/></w:rPr>"] : ["", ""];
  return `<w:p>${ppr}<w:r>${rpr}<w:t xml:space="preserve">${escapeXml(text)}</w:t></w:r></w:p>`;
}

/** A DOCX package around the given body XML, with further parts. */
function docx(body: string, extra: [string, Buffer][] = []): Buffer {
  const document = '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>' +
    '<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">' +
    `<w:body>${body}</w:body></w:document>`;
  const types = '<?xml version="1.0" encoding="UTF-8"?>' +
    '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">' +
    '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>' +
    '<Default Extension="xml" ContentType="application/xml"/>' +
    '<Default Extension="png" ContentType="image/png"/>' +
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
    ...extra,
  ]);
}

/** Two pages: a mixed Arabic paragraph, a Latin one, then enough lines to pass a page. */
function twoPages(): Buffer {
  let body = paragraph(fixture.mixedLine, true) + paragraph(fixture.latinLine);
  for (let index = 0; index < 70; index++) body += paragraph(`Line ${sentinel} ${index}`);
  return docx(body);
}

/** A PNG that declares its size and carries no usable pixels. */
function pngDeclaring(width: number, height: number): Buffer {
  const chunk = (kind: string, data: Buffer) => {
    const body = Buffer.concat([Buffer.from(kind, "latin1"), data]);
    const length = Buffer.alloc(4);
    length.writeUInt32BE(data.length);
    const sum = Buffer.alloc(4);
    sum.writeUInt32BE(crc32(body));
    return Buffer.concat([length, body, sum]);
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header.set([8, 2, 0, 0, 0], 8);
  return Buffer.concat([
    Buffer.from("\x89PNG\r\n\x1a\n", "latin1"),
    chunk("IHDR", header),
    chunk("IDAT", Buffer.from([0x78, 0x01, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01])),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

/** One paragraph of text and one inline picture wider than the renderer decodes. */
function oversizedPicture(): Buffer {
  const drawing = "<w:p><w:r><w:drawing>" +
    '<wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing">' +
    '<wp:extent cx="914400" cy="914400"/>' +
    '<a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">' +
    '<a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">' +
    '<pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">' +
    '<pic:blipFill><a:blip r:embed="rId5" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"/></pic:blipFill>' +
    "</pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>";
  const rels = '<?xml version="1.0" encoding="UTF-8"?>' +
    '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
    '<Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image1.png"/>' +
    "</Relationships>";
  return docx(paragraph("Text above a picture") + drawing, [
    ["word/_rels/document.xml.rels", Buffer.from(rels)],
    ["word/media/image1.png", pngDeclaring(4097, 1)],
  ]);
}

/** The staged gateway behind a local transport. */
async function serve(t: TestContext) {
  const server = createServer(async (req, res) => {
    const response = await handleRequest(new Request("https://" + CANONICAL_HOST + req.url!, { method: req.method }), {
      ASSETS: { async fetch(request) {
        const asset = new URL(request.url).pathname;
        const raw = readFileSync(join(dir, asset));
        if (asset.endsWith(".woff2") || asset.endsWith(".bin")) return new Response(raw);
        return new Response(gzipSync(raw, { level: 9 }), { headers: { "content-encoding": "gzip" } });
      } },
    });
    res.writeHead(response.status, Object.fromEntries(response.headers));
    res.end(Buffer.from(await response.arrayBuffer()));
  });
  server.listen(0, "127.0.0.1");
  t.after(() => server.close());
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  return "http://127.0.0.1:" + address.port;
}

async function open(browser: Browser, origin: string) {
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

const attr = (page: Page, name: string) => page.locator("#enginePanel").getAttribute("data-engine-" + name);

/** The worker is ready and at least one frame was drawn to the shell canvas. */
async function presented(page: Page, attrs: Record<string, string> = {}) {
  await page.locator("#enginePanel" + Object.entries({ status: "ready", ...attrs })
    .map(([name, value]) => `[data-engine-${name}="${value}"]`).join("") + ':not([data-engine-frames="0"])').waitFor();
}

async function openFile(page: Page, name: string, mimeType: string, buffer: Buffer) {
  await page.locator("#fileInput").setInputFiles({ name, mimeType, buffer });
  await page.locator("#editorView.active").waitFor();
}

async function closeDocument(page: Page) {
  await page.locator("#btnCloseDoc").click();
  await page.locator("#btnOpenTop:focus").waitFor();
}

async function setLang(page: Page, lang: string) {
  if (await page.evaluate(() => document.documentElement.lang) !== lang) {
    await page.locator('#langToggle[data-lang="' + lang + '"]').click();
  }
  await page.waitForFunction(l => document.documentElement.lang === l, lang);
}

/** Wait until an element's text is exactly `text`. */
async function shows(page: Page, selector: string, text: string) {
  await page.waitForFunction(
    ([s, wanted]) => (document.querySelector(s) as HTMLElement | null)?.innerText.trim() === wanted,
    [selector, text] as const,
  );
}

/** Count the canvas's opaque white paper and dark ink pixels, now. */
function pixels(page: Page) {
  return page.evaluate(() => {
    const canvas = document.querySelector("#engineCanvas") as HTMLCanvasElement;
    const data = canvas.getContext("2d")!.getImageData(0, 0, canvas.width, canvas.height).data;
    let paper = 0;
    let ink = 0;
    for (let i = 0; i < data.length; i += 4) {
      if (data[i + 3] !== 255) continue;
      if (data[i] === 255 && data[i + 1] === 255 && data[i + 2] === 255) paper++;
      else if (data[i] < 80 && data[i + 1] < 80 && data[i + 2] < 80) ink++;
    }
    return { width: canvas.width, height: canvas.height, paper, ink };
  });
}

/**
 * The canvas's pixels once a page is on it. A resize clears a canvas until its
 * next frame, so one early look can find it blank; a canvas that stays blank
 * is returned as it is after five seconds, for the caller to refuse.
 */
async function inked(page: Page) {
  const deadline = Date.now() + 5000;
  let seen = await pixels(page);
  while ((seen.paper <= 1000 || seen.ink <= 20) && Date.now() < deadline) {
    await page.waitForTimeout(50);
    seen = await pixels(page);
  }
  return seen;
}

type Step =
  | { kind: "start" | "end" | "blur" }
  | { kind: "input"; value: string; inputType?: string; composing?: boolean };

/** Dispatch DOM events on the editing surface, setting its value before each input. */
function drive(page: Page, steps: Step[]) {
  return page.locator("#editorSurface").evaluate((el: HTMLTextAreaElement, list: Step[]) => {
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

/** Set the surface value without an event, as an input method does before `compositionend`. */
function setValue(page: Page, value: string) {
  return page.locator("#editorSurface").evaluate((el: HTMLTextAreaElement, v: string) => { el.value = v; }, value);
}

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  test(name + " shows a DOCX as pages and text nodes and offers it for editing in place", async t => {
    const origin = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log } = await open(browser, origin);

    await openFile(page, fixture.docxFilename, docxType, twoPages());
    await presented(page, { generation: "1" });
    assert.equal(await page.locator("#engineStatus").innerText(), fixture.locales.en.ready);
    assert.equal(await page.locator("#enginePartial").isVisible(), false);

    // Paragraphs are projected as text nodes with their own direction.
    const mirror = page.locator("#engineSemantics");
    const first = mirror.locator("#engine-node-0");
    assert.equal(await first.textContent(), fixture.mixedLine);
    assert.equal(await first.getAttribute("dir"), "rtl");
    const second = mirror.locator("#engine-node-1");
    assert.equal(await second.textContent(), fixture.latinLine);
    assert.equal(await second.getAttribute("dir"), "ltr");
    assert.equal(await mirror.locator(":scope > :not(p)").count(), 0);

    // The page is painted by the engine: white paper with dark glyphs on it.
    const image = await inked(page);
    assert.ok(image.width > 0 && image.height > 0);
    assert.ok(image.paper > 1000, "paper pixels " + image.paper);
    assert.ok(image.ink > 20, "ink pixels " + image.ink);

    // The engine edits this document in place, so the plain text surface steps aside.
    await page.locator('#enginePanel[data-engine-rich="true"]').waitFor();
    assert.equal(await page.locator("#editorSurface").isVisible(), false);
    assert.equal(await page.locator("#editorSurface").evaluate((el: HTMLTextAreaElement) => el.readOnly), true);

    // Nothing from the document reaches the console.
    assert.doesNotMatch(log.join("\n"), /TOP_SECRET_DOCUMENT_BODY|VAULT_KEY_XYZ|مُحَمَّدٌ|Second paragraph|تَقْرِير/);
  });

  test(name + " says so when a document cannot be shown or a page is incomplete", async t => {
    const origin = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log } = await open(browser, origin);

    // Not a package at all: the engine refuses it and the status says so.
    await openFile(page, fixture.docxFilename, docxType, Buffer.from("PK\x03\x04" + sentinel, "latin1"));
    await shows(page, "#engineStatus", fixture.locales.en.unreadable);
    assert.equal(await attr(page, "status"), "stopped");
    await setLang(page, "ar");
    await shows(page, "#engineStatus", fixture.locales.ar.unreadable);
    await setLang(page, "en");
    await closeDocument(page);

    // A picture the renderer leaves out: the page is shown and marked incomplete.
    await openFile(page, fixture.docxFilename, docxType, oversizedPicture());
    await presented(page);
    await page.locator("#enginePartial").waitFor({ state: "visible" });
    assert.equal((await page.locator("#enginePartial").innerText()).trim(), fixture.locales.en.partial);
    await setLang(page, "ar");
    await shows(page, "#enginePartial", fixture.locales.ar.partial);

    assert.doesNotMatch(log.join("\n"), /TOP_SECRET_DOCUMENT_BODY|VAULT_KEY_XYZ|Text above/);
  });

  test(name + " commits a composition once, whatever order its events arrive in", async t => {
    const origin = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log } = await open(browser, origin);
    const mirror = page.locator("#engineSemantics #engine-node-0");
    const rev = async () => Number(await attr(page, "rev"));
    const settled = async (wanted: number, text: string) => {
      await presented(page, { rev: String(wanted), sync: "true" });
      await page.waitForFunction(
        value => document.querySelector("#engine-node-0")?.textContent === value, text);
    };
    /** Give a wrong commit time to show up before asserting that nothing changed. */
    const unchanged = async (wanted: number, text: string) => {
      await page.waitForTimeout(300);
      assert.equal(await rev(), wanted);
      assert.equal(await mirror.textContent(), text);
    };

    await openFile(page, fixture.textFilename, "text/plain", Buffer.from(fixture.base));
    await presented(page, { generation: "1", rev: "0" });
    assert.equal(await mirror.textContent(), fixture.base);

    // Text still being composed never reaches the engine.
    await drive(page, [{ kind: "start" }, { kind: "input", value: fixture.preedit, composing: true }]);
    await unchanged(0, fixture.base);

    // `compositionend` before the final `input`: one commit, and the repeat is ignored.
    await setValue(page, fixture.composed);
    await drive(page, [{ kind: "end" }, { kind: "input", value: fixture.composed }]);
    await settled(1, fixture.composed);
    await unchanged(1, fixture.composed);

    // A combining mark joins the letter before it, in one commit.
    await drive(page, [
      { kind: "start" },
      { kind: "input", value: fixture.withKasra, composing: true },
      { kind: "end" },
    ]);
    await settled(2, fixture.withKasra);

    // A cancelled composition leaves the text as it was.
    await drive(page, [{ kind: "start" }, { kind: "input", value: fixture.withKasra + "x", composing: true }]);
    await setValue(page, fixture.withKasra);
    await drive(page, [{ kind: "end" }]);
    await unchanged(2, fixture.withKasra);

    // The final `input` before `compositionend`, not flagged as composing.
    let text = fixture.withKasra + " A";
    await drive(page, [{ kind: "start" }, { kind: "input", value: text }, { kind: "end" }]);
    await settled(3, text);

    // Focus leaving the surface ends the composition, and a late end adds nothing.
    text += "B";
    await drive(page, [{ kind: "start" }, { kind: "input", value: text, composing: true }, { kind: "blur" }]);
    await settled(4, text);
    await drive(page, [{ kind: "end" }, { kind: "input", value: text }]);
    await unchanged(4, text);

    // Pasted markup stays literal text.
    text += fixture.pastedMarkup;
    await drive(page, [{ kind: "input", value: text, inputType: "insertFromPaste" }]);
    await settled(5, text);
    assert.equal(await page.locator("#engineSemantics b").count(), 0);

    // The count is exact: one more edit is one more revision.
    text += "!";
    await drive(page, [{ kind: "input", value: text }]);
    await settled(6, text);
    assert.equal(await page.locator("#editorSurface").inputValue(), text);

    assert.doesNotMatch(log.join("\n"), /ابت|onclick|مسودة/);
  });
}
