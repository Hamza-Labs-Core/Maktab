/**
 * Shared pieces of the tests of slides, presenter and presenter-edit: the decks, the staged
 * gateway behind a local transport, and helpers for the page of the editor.
 */

import assert from "node:assert/strict";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { type TestContext } from "node:test";
import { crc32, deflateSync, gzipSync } from "node:zlib";
import { type Browser, type Download, type Page, type BrowserType } from "playwright";
import { CANONICAL_HOST, handleRequest } from "../../workers/edge-gateway/src/index.ts";
import { unzip, zip } from "./nosos-kit.ts";

export const dir = "workers/edge-gateway/public";
const manifest = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
const trapSource = readFileSync(new URL("./fixtures/trap.mjs", import.meta.url), "utf8");
export const notesPptx = readFileSync(new URL("./fixtures/notes.pptx", import.meta.url));
export const flattenedPptx = readFileSync(new URL("./fixtures/flattened.pptx", import.meta.url));
export const macrosPptx = readFileSync(new URL("./fixtures/macros.pptx", import.meta.url));
export const fittedPptx = readFileSync(new URL("./fixtures/fitted.pptx", import.meta.url));
export const boldPptx = readFileSync(new URL("./fixtures/bold.pptx", import.meta.url));
/** One slide with two boxes, each a slide number. */
export const fieldsPptx = readFileSync(new URL("./fixtures/fields.pptx", import.meta.url));
/** The same with macros. */
export const macrosFieldsPptx = readFileSync(new URL("./fixtures/macros-fields.pptx", import.meta.url));
export const gradientPptx = readFileSync(new URL("./fixtures/gradient.pptx", import.meta.url));
/** Six objects: a picture, a gradient, a pattern and a color as fill, a thin outline, and text in two sizes. */
export const fillsPptx = readFileSync(new URL("./fixtures/fills.pptx", import.meta.url));
/**
 * Seven objects: a rectangle with the outline of its style, one with that of its layout, a group
 * of a rounded rectangle with the outline of its style and an ellipse with its own, a connector,
 * a rectangle with text, a style and an outline of its own, and a connector with the line of its
 * style. The lines of the theme are 0.75, 2 and 3 points wide.
 */
export const outlinesPptx = readFileSync(new URL("./fixtures/styled-outlines.pptx", import.meta.url));

/** `count` shapes on one slide, each filled with another photo of 3000 by 2000 pixels. */
export function photosPptx(count: number): Buffer {
  const [w, h] = [3000, 2000];
  const chunk = (kind: string, body: Buffer) => {
    const [size, sum, named] = [Buffer.alloc(4), Buffer.alloc(4), Buffer.concat([Buffer.from(kind, "latin1"), body])];
    size.writeUInt32BE(body.length);
    sum.writeUInt32BE(crc32(named));
    return Buffer.concat([size, named, sum]);
  };
  const head = Buffer.alloc(13);
  head.writeUInt32BE(w, 0);
  head.writeUInt32BE(h, 4);
  head.set([8, 2], 8);
  const photo = (n: number) => {
    const rows = Buffer.alloc((w * 3 + 1) * h);
    for (let y = 0; y < h; y += 1) {
      const at = y * (w * 3 + 1);
      rows.fill(Buffer.from([(n * 37 + (y >> 3)) & 255, (n * 91) & 255, (y >> 2) & 255]), at + 1, at + 1 + w * 3);
    }
    return Buffer.concat([
      Buffer.from("\x89PNG\r\n\x1a\n", "latin1"),
      chunk("IHDR", head), chunk("IDAT", deflateSync(rows, { level: 1 })), chunk("IEND", Buffer.alloc(0)),
    ]);
  };
  const parts = unzip(fillsPptx);
  const [slide, rels] = ["ppt/slides/slide1.xml", "ppt/slides/_rels/slide1.xml.rels"];
  const xml = parts.get(slide)!.toString();
  const one = xml.match(/<p:sp>[^]*?<\/p:sp>/)![0];
  const shapes = Array.from({ length: count }, (_, n) => one
    .replace('id="2" name="Picture"', `id="${n + 2}" name="Photo ${n + 1}"`)
    .replace("rId9", `rId${n + 100}`)
    .replace(/<a:off [^>]*\/><a:ext [^>]*\/>/, `<a:off x="${300_000 + (n % 5) * 1_720_000}" y="${300_000 + Math.floor(n / 5) * 1_150_000}"/><a:ext cx="1600000" cy="1050000"/>`)
    .replace(/<a:t>[^<]*/, `<a:t>Photo ${n + 1}`));
  parts.set(slide, Buffer.from(xml.slice(0, xml.indexOf("<p:sp>")) + shapes.join("") + xml.slice(xml.lastIndexOf("</p:sp>") + 7)));
  const type = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";
  parts.set(rels, Buffer.from(parts.get(rels)!.toString().replace("</Relationships>", shapes.map((_, n) =>
    `<Relationship Id="rId${n + 100}" Type="${type}" Target="../media/photo${n + 1}.png"/>`).join("") + "</Relationships>")));
  shapes.forEach((_, n) => parts.set(`ppt/media/photo${n + 1}.png`, photo(n)));
  return zip([...parts]);
}

export const SECRET_NOTE_SENTINEL = "MAKTAB_PRIVATE_NOTE_SENTINEL_S0106";

export async function serve(t: TestContext) {
  const state = {
    served: [] as Array<{ path: string; bytes: number }>,
    traps: [] as number[],
    /** The bold font is not answered before this is done. */
    bold: Promise.resolve(),
  };
  const server = createServer(async (req, res) => {
    const reqPath = req.url!;
    if (reqPath.startsWith("/assets/pack-weights.")) await state.bold;
    let injected = false;
    const response = await handleRequest(new Request("https://" + CANONICAL_HOST + reqPath, { method: req.method }), {
      ASSETS: {
        async fetch(request) {
          const asset = new URL(request.url).pathname;
          let raw = readFileSync(join(dir, asset));
          if (asset === manifest.workers.shara2e7 && state.traps.length) {
            injected = true;
            const after = String(state.traps.shift());
            raw = Buffer.concat([raw, Buffer.from("\n" + trapSource.replace('"__TRAP_AFTER__"', after))]);
          }
          if (asset.endsWith(".woff2") || asset.endsWith(".bin")) return new Response(raw);
          return new Response(gzipSync(raw, { level: 9 }), { headers: { "content-encoding": "gzip" } });
        },
      },
    });
    const body = Buffer.from(await response.arrayBuffer());
    const headers = Object.fromEntries(response.headers);
    if (injected) headers["cache-control"] = "no-store";
    if (reqPath !== "/favicon.ico") state.served.push({ path: reqPath, bytes: body.length });
    res.writeHead(response.status, headers);
    res.end(body);
  });
  server.listen(0, "127.0.0.1");
  t.after(() => server.close());
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  return { state, origin: "http://127.0.0.1:" + address.port };
}

/** The size of the picture for a 16:9 slide on the editor's page: the pixels it covers. */
export function slideOnScreen(page: Page) {
  return page.evaluate(() => {
    const { clientWidth, clientHeight } = document.querySelector("#engineCanvas")!;
    const edge = Math.min(2048, Math.max(320, Math.round(Math.max(clientWidth, clientHeight) * devicePixelRatio)));
    return [edge, Math.round(edge * 9 / 16)];
  });
}

export async function openApp(browser: Browser, origin: string) {
  const context = await browser.newContext({
    locale: "en-US",
    viewport: { width: 1440, height: 1100 },
    reducedMotion: "reduce",
    acceptDownloads: true,
  });
  // P3: Instrument MessagePort.prototype.postMessage across every window in this context
  // so tests can inspect actual audience channel payloads for private speaker notes.
  await context.addInitScript(() => {
    const records: string[] = [];
    (window as unknown as { __maktabChannelPayloads: string[] }).__maktabChannelPayloads = records;
    const orig = MessagePort.prototype.postMessage;
    MessagePort.prototype.postMessage = function (message: unknown, ...rest: unknown[]) {
      try {
        const decoder = new TextDecoder("utf-8", { fatal: false });
        if (message && typeof message === "object") {
          for (const [k, v] of Object.entries(message as Record<string, unknown>)) {
            if (typeof v === "string") {
              records.push(`${k}:${v}`);
            } else if (v instanceof ArrayBuffer) {
              const slice = new Uint8Array(v, 0, Math.min(v.byteLength, 2048));
              records.push(`${k}:len=${v.byteLength}:${decoder.decode(slice)}`);
            }
          }
        } else if (typeof message === "string") {
          records.push(message);
        }
      } catch {
        // Never interfere with transfer semantics.
      }
      return orig.apply(this, [message, ...(rest as [])]);
    };
  });
  const page = await context.newPage();
  const log: string[] = [];
  const external: string[] = [];
  const errors: string[] = [];
  page.on("console", msg => log.push(msg.text()));
  page.on("pageerror", err => errors.push(err.message));
  page.on("request", request => {
    if (new URL(request.url()).origin !== origin) external.push(request.url());
  });
  await page.goto(origin);
  await page.locator("#btnOpenMain").waitFor();
  return { context, page, log, external, errors };
}

export async function readDownload(download: Download): Promise<Buffer> {
  const stream = await download.createReadStream();
  assert.ok(stream, "expected download stream");
  const chunks: Buffer[] = [];
  for await (const chunk of stream) {
    chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
  }
  return Buffer.concat(chunks);
}

export async function closeDoc(page: Page) {
  await page.locator("#btnCloseDoc").click();
  await page.locator("#btnOpenTop:focus").waitFor();
}

export function assertPresenterTelemetryRedacted(log: string[]) {
  const joined = log.join("\n");
  assert.doesNotMatch(
    joined,
    /MAKTAB_PRIVATE_NOTE_SENTINEL_S0106|HIDDEN_NOTE_SENTINEL|CLOSING_PRIVATE_NOTE|FLAT_NOTE_SENTINEL|notes\.pptx|flattened\.pptx|gradient\.pptx/,
  );
  const telemetry = log.filter(line => line.startsWith("{") && line.includes('"event"'));
  assert.ok(telemetry.length > 0, "expected structured telemetry lines");
  for (const line of telemetry) {
    assert.doesNotMatch(line, /RuntimeError|unreachable|\/assets\/|\.js:\d+/);
    for (const value of Object.values(JSON.parse(line))) {
      assert.ok(typeof value === "number" || (typeof value === "string" && value.length <= 64), line);
    }
  }
}

/**
 * Open the list of objects with the mouse. A click that leaves it closed fails with what
 * the page saw of that click: where each event landed and where the summary was then.
 */
export async function clickObjectsOpen(page: Page) {
  await page.evaluate(() => {
    const seen: string[] = [];
    (window as unknown as { __objectClicks: string[] }).__objectClicks = seen;
    for (const type of ["mousedown", "mouseup", "click", "toggle"]) {
      document.addEventListener(type, (ev) => {
        const at = ev.target instanceof Element ? ev.target.id || ev.target.tagName : "document";
        const y = ev instanceof MouseEvent ? ev.clientY : null;
        const top = document.querySelector("#slideObjectsTitle")?.getBoundingClientRect().top;
        seen.push(`${type} on ${at}, y ${y}, summary top ${top}, prevented ${ev.defaultPrevented}`);
      }, true);
    }
  });
  await page.locator("#slideObjectsTitle").click();
  try {
    await page.locator("#slideObjects[open]").waitFor();
  } catch (error) {
    const seen = await page.evaluate(() => (window as unknown as { __objectClicks: string[] }).__objectClicks);
    throw new Error("the list of objects stayed closed after a click: " + JSON.stringify(seen), { cause: error });
  }
}

export const SCENE = { list: "#shara2e7ShapeList button", box: "#shara2e7SelectionOverlay", at: "data-shape-", app: "shara2e7" } as const;

/** Opens notes.pptx, or another deck, for editing with its first shape selected. */
export function notesOpener(engine: BrowserType) {
  return async function openNotes(t: TestContext, first: Buffer = notesPptx, bold?: Promise<void>) {
    const { origin, state } = await serve(t);
    if (bold) state.bold = bold;
    const browser = await engine.launch();
    t.after(() => browser.close());
    const app = await openApp(browser, origin);
    const open = '#shara2e7Editor[data-deck-slides="3"][data-deck-editing="true"]';
    // A saved deck has as many slides as the first one.
    const load = async (buffer: Buffer = first) => {
      await app.page.locator("#fileInput").setInputFiles({
        name: "notes.pptx",
        mimeType: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        buffer,
      });
      await app.page.locator("#shara2e7BeginEdit").click();
      const single = '#shara2e7Editor[data-deck-slides="1"][data-deck-editing="true"]';
      const isSingle = first !== notesPptx || [macrosPptx, fieldsPptx, macrosFieldsPptx].includes(buffer);
      await app.page.locator(isSingle ? single : open).waitFor();
      // Only setup here: the keyboard opens the list wherever the summary is on screen.
      if (!(await app.page.locator("#slideObjects[open]").count())) {
        await app.page.locator("#slideObjectsTitle").press("Enter");
      }
      await app.page.locator("#slideObjects[open]").waitFor();
      await app.page.locator("#shara2e7ShapeList button").first().click();
      await app.page.locator("#shara2e7EditText:enabled").waitFor();
    };
    await load();
    return { ...app, open, load };
  };
}
