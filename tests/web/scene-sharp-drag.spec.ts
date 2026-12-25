/**
 * What changes in a diagram on a 4K or 8K screen is drawn into the sharp picture: it never gets
 * softer while something is dragged, moved with the keys or typed, and nothing else is drawn.
 *
 * Which areas are drawn is tested without a browser in crates/maktab-wasm, and what happens to
 * an answer that comes late or not at all in crates/maktab-web/tests/worker.rs.
 */

import assert from "node:assert/strict";
import { test, type TestContext } from "node:test";
import { chromium, firefox, webkit, type BrowserType, type Page } from "playwright";
import { diagramRev, isDiagramRev, openApp, SCENE, serve } from "./diagram-kit.ts";
import { holdAndMove } from "./drag-kit.ts";
import { bentDrawio, chooseLine, handle } from "./line-kit.ts";
import { openText } from "./scene-kit.ts";

const SHARP = "#engineSharp:not([hidden])";

type Watch = {
  /** When a changed part of the picture was asked for, and when one was drawn. */
  asked: number[]; drawn: number[];
  /** How often the usual picture was drawn, and the sharp one was gone. */
  usual: number; gone: number;
};
type Watched = { sharpWatch: Watch };

const watch = (page: Page) => page.evaluate(() => {
  const all = window as unknown as Watched;
  all.sharpWatch = { asked: [], drawn: [], usual: 0, gone: 0 };
  const post = Worker.prototype.postMessage;
  Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
    // As in `holdWorker`: 40 and 13 asks for what changed in a sharp picture.
    const [asked, scene] = new Uint8Array((args[0] as { header?: ArrayBuffer }).header ?? []).subarray(34);
    if (asked === 40 && scene === 13) all.sharpWatch.asked.push(performance.now());
    (post as (...a: unknown[]) => void).apply(this, args);
  } as typeof post;
  let isNoted = false;
  for (const way of ["drawImage", "putImageData"] as const) {
    const draw = CanvasRenderingContext2D.prototype[way] as unknown as (...a: unknown[]) => void;
    Object.assign(CanvasRenderingContext2D.prototype, {
      [way](this: CanvasRenderingContext2D, ...args: unknown[]) {
        draw.apply(this, args);
        if (this.canvas.id === "engineCanvas") all.sharpWatch.usual += 1;
        if (this.canvas.id !== "engineSharp" || isNoted) return;
        // All areas of one answer are one picture.
        isNoted = true;
        queueMicrotask(() => {
          isNoted = false;
          all.sharpWatch.drawn.push(performance.now());
        });
      },
    });
  }
  const canvas = document.querySelector<HTMLCanvasElement>("#engineSharp")!;
  new MutationObserver(() => { if (canvas.hidden) all.sharpWatch.gone += 1; })
    .observe(canvas, { attributeFilter: ["hidden"] });
});

const startAgain = (page: Page) => page.evaluate(() => {
  (window as unknown as Watched).sharpWatch = { asked: [], drawn: [], usual: 0, gone: 0 };
});

const watched = (page: Page) => page.evaluate(() => (window as unknown as Watched).sharpWatch);

/** Nothing has been asked for or drawn for a while. */
const isStill = (page: Page) => page.waitForFunction(() => {
  const { asked, drawn } = (window as unknown as Watched).sharpWatch;
  const [ask, draw] = [asked.at(-1) ?? 0, drawn.at(-1) ?? 0];
  // Without a change there is an answer, but nothing is drawn.
  return performance.now() - Math.max(ask, draw) > (draw >= ask ? 300 : 2_000);
});

/** The sharp picture on screen: the same one has the same name. */
async function picture(page: Page): Promise<string> {
  await isStill(page);
  return page.evaluate(() => {
    const canvas = document.querySelector<HTMLCanvasElement>("#engineSharp")!;
    if (canvas.hidden || !canvas.width) return "none";
    const { data } = canvas.getContext("2d")!.getImageData(0, 0, canvas.width, canvas.height);
    let sum = 7;
    for (const pixel of new Uint32Array(data.buffer)) sum = (Math.imul(sum, 31) + pixel) | 0;
    return `${canvas.width}x${canvas.height} ${sum}`;
  });
}

/** Every pixel of the diagram is drawn anew, as when somebody comes back to the tab. */
async function drawAnew(page: Page) {
  await page.evaluate(() => {
    for (const hidden of [true, false]) {
      Object.defineProperty(document, "hidden", { configurable: true, value: hidden });
      document.dispatchEvent(new Event("visibilitychange"));
    }
  });
  await page.locator(SHARP).waitFor({ state: "attached" });
}

/** What the screen shows around a place, without the handles. */
async function screen(page: Page, [x, y]: [number, number]): Promise<Buffer> {
  const clip = await page.evaluate(([x, y]) => {
    const { left, top, right, bottom } = document.querySelector("#engineSharp")!.getBoundingClientRect();
    const [width, height] = [600, 400];
    const within = (at: number, from: number, to: number) => Math.round(Math.max(from, Math.min(at, to)));
    return { x: within(x! - width / 2, left, right - width), y: within(y! - height / 2, top, bottom - height), width, height };
  }, [x, y]);
  return page.screenshot({
    clip, scale: "device", style: "#pdfViewport :not(canvas):not(:has(canvas)) { opacity: 0 !important; }",
  });
}

const middle = (times: number[]) => Math.round([...times].sort((a, b) => a - b)[Math.floor(times.length / 2)] ?? 0);

/** How long each step took from the question to the picture. */
function steps({ asked, drawn }: Watch): number[] {
  return asked.flatMap((from, i) => {
    const at = drawn.find(at => at >= from);
    return at !== undefined && at <= (asked[i + 1] ?? Infinity) ? [at - from] : [];
  });
}

function staysSharp(seen: Watch, what: string) {
  assert.deepEqual([seen.gone, seen.usual], [0, 0], `${what}: how often the sharp picture was gone, and the usual one was drawn; ${JSON.stringify(seen)}`);
  assert.ok(seen.drawn.length > 0, `${what}: it is seen`);
}

async function open(t: TestContext, engine: BrowserType, height: number, deviceScaleFactor: number) {
  const { origin } = await serve(t);
  const browser = await engine.launch();
  t.after(() => browser.close());
  const app = await openApp(browser, origin, false, { viewport: { width: 1920, height }, deviceScaleFactor });
  await app.page.locator("#fileInput").setInputFiles({
    name: "bends.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: bentDrawio(),
  });
  await app.page.locator('#rosoomEditor[data-rosoom-nodes="3"]').waitFor();
  await app.page.locator("#rosoomFitPage").click();
  await watch(app.page);
  assert.equal(app.page.workers().length, 1);
  await workerClock(app.page, "stands");
  await drawAnew(app.page);
  return app;
}

/** The clock by which the worker knows whether something takes too long. It `stands`, so that
 * what is drawn does not depend on how fast the computer is, or is `late` each time the worker
 * looks at it. How long the steps really take is printed. */
const workerClock = (page: Page, how: "stands" | "late") => Promise.all(page.workers().map(worker => worker.evaluate(step => {
  let now = Date.now();
  Date.now = () => (now += step);
}, how === "late" ? 1_000 : 0)));

const chooseShape = async (page: Page) => {
  await page.locator(SCENE.list).first().click();
  await page.locator(SCENE.box).waitFor();
};

/** A shape with two connectors, the arrow at the end of one of them, and a bend. In the middle
 * of the drag there is the picture that comes after it, and the one that is drawn anew. */
async function dragsStaySharp(page: Page, t: TestContext, what: string) {
  for (const [part, choose, held, by] of [
    ["a shape with connectors", () => chooseShape(page), SCENE.box, [90, 120]],
    ["an arrow", () => chooseLine(page, 0), handle("end"), [-60, 150]],
    ["a bend", () => chooseLine(page, 0), handle("bend-0"), [70, 110]],
  ] as Array<[string, () => Promise<void>, string, [number, number]]>) {
    const name = `${what}, ${part}`;
    await choose();
    const rest = await picture(page);
    const rev = await diagramRev(page);
    await startAgain(page);
    const box = (await page.locator(held).boundingBox())!;
    const pointer: [number, number] = [box.x + box.width / 2 + by[0], box.y + box.height / 2 + by[1]];
    // Alt keeps the grid from pulling at it.
    await page.keyboard.down("Alt");
    await holdAndMove(page, held, by, 30);
    const during = await picture(page);
    const seen = await watched(page);
    const times = steps(seen);
    t.diagnostic(`${name}: ${times.length} steps of a drag, each ${middle(times)} ms from the question to the picture, at most ${Math.round(Math.max(0, ...times))} ms; ${times.map(Math.round).join(" ")}`);
    staysSharp(seen, name);
    assert.notEqual(during, rest, `${name}: it is seen while it is dragged`);
    assert.equal(await diagramRev(page), rev, `${name}: the document has nothing of it yet`);
    const shot = await screen(page, pointer);

    await page.mouse.up();
    await page.keyboard.up("Alt");
    await isDiagramRev(page, rev + 1);
    assert.equal(await picture(page), during, `${name}: it stays as it was shown`);
    staysSharp(await watched(page), name);
    await drawAnew(page);
    assert.equal(await picture(page), during, `${name}: all of it drawn anew is the same`);
    assert.ok(shot.equals(await screen(page, pointer)), `${name}: the screen shows the same at rest`);

    await page.locator("#rosoomUndo:enabled").click();
    await isDiagramRev(page, rev + 2);
    assert.equal(await picture(page), rest, `${name}: undone`);
  }
}

for (const engine of [chromium, firefox, webkit]) {
  test(engine.name() + " what is dragged, moved or typed on a 4K screen is sharp all the time", async t => {
    const { page, errors } = await open(t, engine, 1200, 2);
    await dragsStaySharp(page, t, "4K");

    await chooseShape(page);
    await isStill(page);
    await startAgain(page);
    const rev = await diagramRev(page);
    await page.locator("#pdfViewport").focus();
    for (let i = 0; i < 4; i += 1) await page.keyboard.press("ArrowRight");
    await isDiagramRev(page, rev + 4);
    await isStill(page);
    staysSharp(await watched(page), "arrow keys");

    await startAgain(page);
    await openText(page);
    await page.keyboard.type("نص sharp", { delay: 30 });
    await page.keyboard.press("Escape");
    await page.locator("#sceneText:focus").waitFor({ state: "detached" });
    const typed = await picture(page);
    staysSharp(await watched(page), "typing");
    await drawAnew(page);
    assert.equal(await picture(page), typed, "all of it drawn anew is the same");
    assert.deepEqual(errors, []);
  });
}

test("chromium what is dragged on an 8K screen is sharp all the time", async t => {
  const { page, errors } = await open(t, chromium, 1080, 4);
  await dragsStaySharp(page, t, "8K");

  // A step that takes too long: there is the usual picture, and a sharp one after the drag.
  await chooseShape(page);
  await isStill(page);
  await startAgain(page);
  await workerClock(page, "late");
  const rev = await diagramRev(page);
  await holdAndMove(page, SCENE.box, [90, 120], 5);
  await page.waitForFunction(() => {
    const { usual, gone } = (window as unknown as Watched).sharpWatch;
    return usual > 0 && gone > 0;
  });
  await page.mouse.up();
  await isDiagramRev(page, rev + 1);
  await page.locator(SHARP).waitFor({ state: "attached" });
  await workerClock(page, "stands");
  const after = await picture(page);
  await drawAnew(page);
  assert.equal(await picture(page), after, "it shows the diagram after the drag");
  assert.deepEqual(errors, []);
});
