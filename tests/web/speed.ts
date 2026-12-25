/** Compares launchers that CI built: the time until the page can be used, and what the page
 * itself needs for a key, a movement of the mouse and another language. The launchers take
 * turns, so a slow moment of the machine meets all of them. */
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { gzipSync } from "node:zlib";
import * as playwright from "playwright";
import { XLSX_MIME, openSheet, settled } from "./jadawel-kit.ts";
import { at, docx, openFile, overlay, paragraph, rich, selectEnd } from "./nosos-kit.ts";
import { buildKeyboardNavXlsx } from "./fixtures/generate-sparse.ts";

const ROUNDS = 20;
const slowdown = Number(process.argv[3] ?? 1);
const name = process.argv[2] as "chromium" | "firefox" | "webkit";
const runs = readFileSync(new URL("./speed-runs.txt", import.meta.url), "utf8").trim().split("\n").map(line => line.split(" ")[0]!);
const xlsx = buildKeyboardNavXlsx();
const longText = docx(Array.from({ length: 400 }, (_, i) => paragraph(`Paragraph ${i} of a long document, with enough words to fill more than one line on the page when it is laid out.`)).join(""));
const drawio = readFileSync(new URL("./fixtures/ports.drawio", import.meta.url));

async function serve(run: string) {
  const dir = `workers/edge-${run}/public`;
  const { CANONICAL_HOST, handleRequest } = await import(`../../workers/edge-${run}/src/index.ts`) as typeof import("../../workers/edge-gateway/src/index.ts");
  const packed = new Map<string, Buffer>();
  const server = createServer(async (req, res) => {
    const response = await handleRequest(new Request("https://" + CANONICAL_HOST + req.url, { method: req.method }), {
      ASSETS: { async fetch(request) {
        const path = new URL(request.url).pathname;
        const isPacked = path.endsWith(".woff2") || path.endsWith(".bin");
        if (!packed.has(path)) {
          const raw = readFileSync(join(dir, path));
          packed.set(path, isPacked ? raw : gzipSync(raw, { level: 9 }));
        }
        return new Response(packed.get(path)!, isPacked ? {} : { headers: { "content-encoding": "gzip" } });
      } },
    });
    res.writeHead(response.status, Object.fromEntries(response.headers));
    res.end(Buffer.from(await response.arrayBuffer()));
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  return "http://127.0.0.1:" + (server.address() as { port: number }).port;
}

const results = new Map<string, Map<string, number[]>>();
const add = (what: string, launcher: string, values: number[]) => {
  if (!results.has(what)) results.set(what, new Map());
  const all = results.get(what)!;
  all.set(launcher, [...(all.get(launcher) ?? []), ...values]);
};

const browser = await playwright[name].launch();
const origins = new Map<string, string>();
for (const run of runs) origins.set(run, await serve(run));

async function openPage(launcher: string) {
  const context = await browser.newContext({ locale: "en-US", viewport: { width: 1440, height: 1100 }, reducedMotion: "reduce" });
  const page = await context.newPage();
  if (slowdown > 1) await (await context.newCDPSession(page)).send("Emulation.setCPUThrottlingRate", { rate: slowdown });
  page.on("pageerror", error => console.log(launcher, "error:", error.message));
  page.on("requestfailed", request => console.log(launcher, "failed:", request.url(), request.failure()?.errorText));
  page.on("response", response => { if (response.status() >= 400) console.log(launcher, response.status(), response.url()); });
  page.on("console", message => { if (message.type() === "error") console.log(launcher, message.text()); });
  await page.addInitScript(() => {
    const w = window as unknown as { usable: number; spent: number[]; frames: number[]; watch: string };
    w.spent = [];
    w.frames = [];
    w.watch = "";
    const observer = new MutationObserver(() => {
      if (!document.querySelector("#btnOpenMain")) return;
      observer.disconnect();
      requestAnimationFrame(() => setTimeout(() => { w.usable = performance.now(); }));
    });
    observer.observe(document, { childList: true, subtree: true });
    // From the first listener until everything that the event started has run.
    for (const type of ["keydown", "pointermove"]) {
      window.addEventListener(type, () => {
        if (w.watch !== type) return;
        const start = performance.now();
        const channel = new MessageChannel();
        channel.port1.onmessage = () => w.spent.push(performance.now() - start);
        channel.port2.postMessage(0);
        requestAnimationFrame(() => {
          const drawn = new MessageChannel();
          drawn.port1.onmessage = () => w.frames.push(performance.now() - start);
          drawn.port2.postMessage(0);
        });
      }, { capture: true });
    }
  });
  const watch = (type: string) => page.evaluate(type => { Object.assign(window, { watch: type, spent: [], frames: [] }); }, type);
  const spent = () => page.evaluate(() => (window as unknown as { spent: number[] }).spent);
  await page.goto(origins.get(launcher)!);
  await page.locator("#btnOpenMain").waitFor();
  await page.waitForFunction(() => (window as unknown as { usable?: number }).usable !== undefined);
  add("usable after opening the page", launcher, [await page.evaluate(() => (window as unknown as { usable: number }).usable)]);
  return { context, page, watch, spent };
}

async function measure(launcher: string) {
  const { context, page, watch, spent } = await openPage(launcher);
  await openSheet(page, "speed.xlsx", XLSX_MIME, xlsx);
  await page.locator("#jadawelGrid").focus();
  await watch("keydown");
  await page.keyboard.type("The quick brown fox jumps over the lazy dog");
  add("a letter typed into a cell", launcher, await spent());
  await page.keyboard.press("Escape");
  await settled(page);
  await watch("keydown");
  const start = Date.now();
  for (let i = 0; i < 40; i++) await page.keyboard.press("ArrowDown");
  add("an arrow key in a sheet", launcher, await spent());
  await settled(page);
  add("40 arrow keys until all is drawn", launcher, [Date.now() - start]);
  await watch("");
  for (let i = 0; i < 6; i++) {
    add("another language, with a sheet open", launcher, [await page.evaluate(async () => {
      const start = performance.now();
      document.querySelector<HTMLElement>("#langToggle")!.click();
      await new Promise(done => { const c = new MessageChannel(); c.port1.onmessage = done; c.port2.postMessage(0); });
      return performance.now() - start;
    })]);
    await page.waitForTimeout(30);
  }
  await page.locator("#btnCloseDoc").click();

  await openFile(page, "speed.docx", longText);
  await rich(page);
  await overlay(page).focus();
  await at(page, 0);
  await selectEnd(page);
  await watch("keydown");
  await page.keyboard.type(" the quick brown fox jumps", { delay: 40 });
  await page.waitForTimeout(100);
  add("a letter in a long document, the page's own work", launcher, await spent());
  add("a letter in a long document, until the next frame", launcher, await page.evaluate(() => (window as unknown as { frames: number[] }).frames));
  await watch("");
  await at(page, 0);
  await context.close();
  await shapes(launcher);
}

async function shapes(launcher: string) {
  const { context, page, watch, spent } = await openPage(launcher);

  await page.locator("#fileInput").setInputFiles({ name: "speed.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: drawio });
  await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor();
  await page.locator(".scene-outline-btn").first().click();
  const handle = page.locator("#rosoomResizeHandle");
  await handle.waitFor();
  await handle.scrollIntoViewIfNeeded();
  const box = (await handle.boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.down();
  await watch("pointermove");
  await page.mouse.move(box.x + 90, box.y + 60, { steps: 60 });
  add("a movement while a shape is resized", launcher, await spent());
  await page.mouse.up();
  await context.close();
}

const median = (values: number[]) => [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)]!;
const high = (values: number[]) => [...values].sort((a, b) => a - b)[Math.floor(values.length * 0.95)]!;
for (let round = 0; round < ROUNDS; round++) {
  for (const launcher of round % 2 ? [...runs].reverse() : runs) await measure(launcher);
}
await browser.close();
console.log(`| ${name}${slowdown > 1 ? ` slowed ${slowdown} times` : ""}, milliseconds: median (95th percentile) | ${runs.join(" | ")} |\n|---|${runs.map(() => "---:|").join("")}`);
for (const [what, all] of results) {
  console.log(`| ${what} | ${runs.map(run => `${median(all.get(run)!).toFixed(2)} (${high(all.get(run)!).toFixed(2)})`).join(" | ")} |`);
}
process.exit(0);
