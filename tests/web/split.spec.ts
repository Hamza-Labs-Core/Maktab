/**
 * The trial of a launcher in parts: the views of a show are loaded when slides are opened. This
 * is about the part itself, when it is late or cannot be loaded, and about the time until
 * something is on the page, beside the same program in one piece (`target/whole-public`).
 * What a show does is tested in presenter.spec.ts, with the launcher in parts.
 */

import assert from "node:assert/strict";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { test, type TestContext } from "node:test";
import { gzipSync } from "node:zlib";
import { chromium, firefox, webkit, type Browser, type Page } from "playwright";
import { CANONICAL_HOST, handleRequest } from "../../workers/edge-gateway/src/index.ts";

const parted = "workers/edge-gateway/public";
const whole = "target/whole-public";
const notes = readFileSync(new URL("./fixtures/notes.pptx", import.meta.url));
const isPart = (path: string) => path.startsWith("/assets/maktab-web-split_");
const packed = new Map<string, Buffer>();

async function serve(t: TestContext, dir: string) {
  const state = {
    parts: [] as string[],
    /** The part is not answered before this is done. */
    part: Promise.resolve() as Promise<unknown>,
    /** How often the part is refused. */
    refusals: 0,
    /** A line like many at home: 40 ms to the server, 20 Mbit a second for each file. */
    isFar: false,
  };
  const server = createServer(async (req, res) => {
    const path = req.url!;
    if (isPart(path)) {
      state.parts.push(path);
      await state.part;
      if (state.refusals > 0) {
        state.refusals -= 1;
        res.writeHead(503).end();
        return;
      }
    }
    const response = await handleRequest(new Request("https://" + CANONICAL_HOST + path, { method: req.method }), {
      ASSETS: {
        async fetch(request) {
          const file = join(dir, new URL(request.url).pathname);
          if (/\.(?:woff2|bin)$/.test(file)) return new Response(readFileSync(file));
          if (!packed.has(file)) packed.set(file, gzipSync(readFileSync(file), { level: 9 }));
          return new Response(packed.get(file)!, { headers: { "content-encoding": "gzip" } });
        },
      },
    });
    const body = Buffer.from(await response.arrayBuffer());
    if (state.isFar) await new Promise(done => setTimeout(done, 40 + body.length / 2_500));
    res.writeHead(response.status, Object.fromEntries(response.headers));
    res.end(body);
  });
  server.listen(0, "127.0.0.1");
  t.after(() => server.close());
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  return { state, origin: "http://127.0.0.1:" + address.port };
}

async function openPage(browser: Browser, origin: string) {
  const context = await browser.newContext({ locale: "en-US", viewport: { width: 1440, height: 1100 }, reducedMotion: "reduce" });
  const page = await context.newPage();
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.goto(origin);
  await page.locator("#btnOpenMain").waitFor();
  return { context, page, errors };
}

const openSlides = (page: Page) => page.locator("#fileInput").setInputFiles({
  name: "notes.pptx",
  mimeType: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
  buffer: notes,
});

/** The canvas has a picture: more than one color. */
const isDrawn = (page: Page, id: string) => page.waitForFunction(id => {
  const canvas = document.querySelector<HTMLCanvasElement>(id);
  if (!canvas || canvas.width < 300 || canvas.height < 100) return false;
  const { data } = canvas.getContext("2d")!.getImageData(0, 0, canvas.width, canvas.height);
  return new Set(new Uint32Array(data.buffer)).size > 1;
}, id);

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  test(name + " the views of a show are loaded once, with the first slides", async t => {
    const { state, origin } = await serve(t, parted);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openPage(browser, origin);
    assert.deepEqual(state.parts, [], "not before there are slides");
    await openSlides(page);
    await isDrawn(page, "#engineCanvas");
    for (let show = 0; show < 2; show += 1) {
      await page.locator("#shara2e7PresentBtn").click();
      await isDrawn(page, "#presenterCurrentCanvas");
      await page.locator("#presenterConsole:focus").waitFor();
      await page.keyboard.press("Escape");
      await page.locator("#shara2e7PresentBtn:focus").waitFor();
      assert.equal(await page.locator("#presenterConsole").count(), 0);
    }
    assert.equal(state.parts.length, 1);
    assert.deepEqual(errors, []);
  });

  test(name + " a show that began before its views are here gets its picture and the focus", async t => {
    const { state, origin } = await serve(t, parted);
    const browser = await engine.launch();
    t.after(() => browser.close());
    for (const isInline of [false, true]) {
      let answer = () => {};
      state.part = new Promise<void>(done => answer = done);
      const { context, page, errors } = await openPage(browser, origin);
      if (isInline) await page.evaluate(() => { window.open = () => null; });
      await openSlides(page);
      await isDrawn(page, "#engineCanvas");
      await page.locator("#shara2e7PresentBtn").click();
      await page.locator("#shara2e7Editor").waitFor({ state: "detached" });
      const [view, canvas] = isInline ? ["#inlineAudienceView", "#inlineAudienceCanvas"] : ["#presenterConsole", "#presenterCurrentCanvas"];
      assert.equal(await page.locator(view).count(), 0);
      answer();
      await isDrawn(page, canvas);
      await page.locator(view + ":focus").waitFor();
      assert.deepEqual(errors, []);
      await context.close();
    }
  });

  test(name + " a show ends when its views cannot be loaded, and the next one loads them", async t => {
    const { state, origin } = await serve(t, parted);
    const browser = await engine.launch();
    t.after(() => browser.close());
    state.refusals = 2;
    const { page, errors } = await openPage(browser, origin);
    await openSlides(page);
    await isDrawn(page, "#engineCanvas");
    await page.locator("#shara2e7PresentBtn").click();
    await page.locator("#toast", { hasText: "could not load" }).waitFor();
    await page.locator("#shara2e7PresentBtn").waitFor();
    await page.locator("#shara2e7PresentBtn").click();
    await isDrawn(page, "#presenterCurrentCanvas");
    assert.equal(state.parts.length, 3);
    assert.deepEqual(errors, []);
  });

  test(name + " how long it takes until something is on the page, in parts and in one piece", async t => {
    const browser = await engine.launch();
    t.after(() => browser.close());
    const sides = { parts: await serve(t, parted), whole: await serve(t, whole) };
    for (const isFar of [false, true]) {
      const times = { parts: [] as number[][], whole: [] as number[][] };
      for (let round = 0; round < 6; round += 1) {
        // Each goes first as often as the other.
        for (const side of round % 2 ? ["parts", "whole"] as const : ["whole", "parts"] as const) {
          sides[side].state.isFar = isFar;
          const start = performance.now();
          const { context, page, errors } = await openPage(browser, sides[side].origin);
          const usable = performance.now();
          await openSlides(page);
          await isDrawn(page, "#engineCanvas");
          const drawn = performance.now();
          await page.locator("#shara2e7PresentBtn").click();
          await isDrawn(page, "#presenterCurrentCanvas");
          times[side].push([usable - start, drawn - usable, performance.now() - drawn]);
          assert.deepEqual(errors, []);
          await context.close();
        }
      }
      for (const [side, rounds] of Object.entries(times)) {
        const said = ["page", "first slide", "show"].map((what, at) => {
          const sorted = rounds.map(round => Math.round(round[at])).sort((a, b) => a - b);
          return `${what} ${(sorted[2] + sorted[3]) / 2} ms (${sorted[0]} to ${sorted[5]})`;
        });
        console.log(`TIMES ${name}, ${isFar ? "far" : "near"}, ${side}: ${said.join(", ")}`);
      }
    }
  });
}
