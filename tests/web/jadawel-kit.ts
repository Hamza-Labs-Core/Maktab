import assert from "node:assert/strict";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { type TestContext } from "node:test";
import { gzipSync } from "node:zlib";
import { type Browser, type Page } from "playwright";
import { CANONICAL_HOST, handleRequest } from "../../workers/edge-gateway/src/index.ts";

export const dir = "workers/edge-gateway/public";
const manifest = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
const trapSource = readFileSync(new URL("./fixtures/trap.mjs", import.meta.url), "utf8");

// Goes in front of the worker's entry module on the wire, so release files carry no test hook.
export const memoryProbe = `{
  const instantiate = WebAssembly.instantiate;
  WebAssembly.instantiate = async (...all) => {
    const made = await instantiate.apply(WebAssembly, all);
    self.testMemory = (made.instance ?? made).exports.memory;
    return made;
  };
}
`;

/** Bytes of the engine's memory. It never shrinks, so this is also the most it ever took. */
export async function workerMemory(page: Page): Promise<number> {
  // Not by address: Firefox does not always give one that can be read.
  for (const worker of page.workers()) {
    const bytes = await worker.evaluate(() => (self as any).testMemory?.buffer.byteLength);
    if (bytes) return bytes;
  }
  assert.fail("no worker with an engine");
}

export async function serve(t: TestContext) {
  const state = {
    served: [] as Array<{ path: string; bytes: number }>,
    traps: [] as number[],
    /** Lets `workerMemory` see the memory of the workers that start from now on. */
    memory: false,
  };
  const server = createServer(async (req, res) => {
    const path = req.url!;
    let injected = false;
    const response = await handleRequest(
      new Request("https://" + CANONICAL_HOST + path, { method: req.method }),
      {
        ASSETS: {
          async fetch(request) {
            const asset = new URL(request.url).pathname;
            let raw = readFileSync(join(dir, asset));
            if (asset === manifest.workers.jadawel && state.traps.length) {
              injected = true;
              const after = String(state.traps.shift());
              raw = Buffer.concat([
                raw,
                Buffer.from("\n" + trapSource.replace('"__TRAP_AFTER__"', after)),
              ]);
            }
            if (asset === manifest.workers.jadawel && state.memory) {
              injected = true;
              raw = Buffer.concat([Buffer.from(memoryProbe), raw]);
            }
            if (asset.endsWith(".woff2") || asset.endsWith(".bin")) return new Response(raw);
            return new Response(gzipSync(raw, { level: 9 }), {
              headers: { "content-encoding": "gzip" },
            });
          },
        },
      },
    );
    const body = Buffer.from(await response.arrayBuffer());
    const headers = Object.fromEntries(response.headers);
    if (injected) headers["cache-control"] = "no-store";
    if (path !== "/favicon.ico") state.served.push({ path, bytes: body.length });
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

/** `prepare` acts on the page before anything of the app is loaded. */
export async function openApp(
  browser: Browser,
  origin: string,
  forceRgba = false,
  prepare?: (page: Page) => Promise<void>,
) {
  const context = await browser.newContext({
    locale: "en-US",
    viewport: { width: 1440, height: 1100 },
    reducedMotion: "reduce",
    acceptDownloads: true,
  });
  const page = await context.newPage();
  const log: string[] = [];
  const external: string[] = [];
  const errors: string[] = [];
  page.on("console", (msg) => log.push(msg.text()));
  page.on("pageerror", (err) => errors.push(err.message));
  page.on("request", (request) => {
    if (new URL(request.url()).origin !== origin) external.push(request.url());
  });
  if (forceRgba) {
    await page.addInitScript(() => {
      Object.defineProperty(window, "OffscreenCanvas", {
        configurable: true,
        writable: true,
        value: undefined,
      });
    });
  }
  await prepare?.(page);
  await page.goto(origin);
  await page.locator("#btnOpenMain").waitFor();
  return { context, page, log, external, errors };
}

export async function openSheet(page: Page, name: string, mimeType: string, buffer: Buffer) {
  await page.locator("#fileInput").setInputFiles({ name, mimeType, buffer });
  await page.locator("#jadawelWorkspace").waitFor();
  await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor();
}

export async function settled(page: Page) {
  const ready = () =>
    document.querySelector("#jadawelWorkspace")?.getAttribute("data-sheet-settled") === "true" &&
    document.querySelector("#enginePanel")?.getAttribute("data-engine-status") === "ready";
  await page.waitForFunction(ready);
  // A view asked for after the last edit may still be on its way.
  await page.waitForTimeout(40);
  await page.waitForFunction(ready);
}

/**
 * The view is settled and the newest picture of it is on the canvas, with one more drawn than
 * `after`. Returns how many were drawn.
 */
export async function drawn(page: Page, after = 0): Promise<number> {
  await page.waitForFunction((after) => {
    const panel = document.querySelector("#enginePanel");
    return document.querySelector("#jadawelWorkspace")?.getAttribute("data-sheet-settled") === "true" &&
      panel?.getAttribute("data-engine-status") === "ready" &&
      Number(panel.getAttribute("data-engine-frames")) > after &&
      document.querySelector("#engineCanvas")?.getAttribute("data-painting") === "false";
  }, after);
  return Number(await page.locator("#enginePanel").getAttribute("data-engine-frames"));
}

/** Paste where the focus is. */
export function pasteText(page: Page, text: string): Promise<void> {
  return page.evaluate((text) => {
    const data = new DataTransfer();
    data.setData("text/plain", text);
    const target = document.activeElement ?? document.body;
    const paste = new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true });
    // Firefox has no `clipboardData` option and would send an empty paste.
    if (paste.clipboardData?.getData("text/plain") !== text) {
      Object.defineProperty(paste, "clipboardData", { value: data });
    }
    if (paste.clipboardData?.getData("text/plain") !== text) throw new Error("the paste carries no text");
    target.dispatchEvent(paste);
  }, text);
}

export const XLSX_MIME = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
