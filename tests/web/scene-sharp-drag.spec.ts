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
import { num, openText } from "./scene-kit.ts";

const SHARP = "#engineSharp:not([hidden])";

/** When a changed part of the picture was asked for, and when all of it was on the canvas.
 * 0: not yet. */
type Step = { asked: number; drawn: number };
/** The same step inside the worker, by its own clock: from the message to the answer, each time
 * the engine looked at the time, when it had the pixels, and when they were a bitmap. The last
 * two are 0 without a bitmap. */
type Turn = { from: number; looks: number[]; pixels: number; bitmap: number; to: number; size: [number, number] };
type Turning = { turn?: Turn; turns: Turn[] };
type Watch = {
  steps: Step[];
  /** When something was drawn in the sharp picture last. */
  last: number;
  /** How often the usual picture was drawn, and the sharp one was gone. */
  usual: number; gone: number;
};
type Watched = { sharpWatch: Watch };

const watch = (page: Page) => page.evaluate(() => {
  const all = window as unknown as Watched;
  all.sharpWatch = { steps: [], last: 0, usual: 0, gone: 0 };
  const post = Worker.prototype.postMessage;
  Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
    // As in `holdWorker`: 40 and 13 asks for what changed in a sharp picture.
    const [asked, scene] = new Uint8Array((args[0] as { header?: ArrayBuffer }).header ?? []).subarray(34);
    if (asked === 40 && scene === 13) all.sharpWatch.steps.push({ asked: performance.now(), drawn: 0 });
    (post as (...a: unknown[]) => void).apply(this, args);
  } as typeof post;
  for (const way of ["drawImage", "putImageData"] as const) {
    const draw = CanvasRenderingContext2D.prototype[way] as unknown as (...a: unknown[]) => void;
    Object.assign(CanvasRenderingContext2D.prototype, {
      [way](this: CanvasRenderingContext2D, ...args: unknown[]) {
        draw.apply(this, args);
        const seen = all.sharpWatch;
        if (this.canvas.id === "engineCanvas") seen.usual += 1;
        if (this.canvas.id !== "engineSharp") return;
        // Noted here and not later: the next question is posted right after it. An answer can
        // have more than one area, and the last of them counts.
        seen.last = performance.now();
        const step = seen.steps.at(-1);
        if (step) step.drawn = seen.last;
      },
    });
  }
  const canvas = document.querySelector<HTMLCanvasElement>("#engineSharp")!;
  new MutationObserver(() => { if (canvas.hidden) all.sharpWatch.gone += 1; })
    .observe(canvas, { attributeFilter: ["hidden"] });
});

/** Notes what the worker does with each question for what changed. A listener of the page would
 * not do: in Chromium it runs after the page has drawn the answer. */
const watchWorker = (page: Page) => Promise.all(page.workers().map(worker => worker.evaluate(() => {
  const all = self as unknown as Turning & { onmessage: (event: MessageEvent) => void };
  all.turns = [];
  const answer = all.onmessage;
  all.onmessage = event => {
    const [asked, scene] = new Uint8Array((event.data as { header?: ArrayBuffer }).header ?? []).subarray(34);
    const isStep = asked === 40 && scene === 13;
    const turn: Turn = { from: performance.now(), looks: [], pixels: 0, bitmap: 0, to: 0, size: [0, 0] };
    all.turn = isStep ? turn : undefined;
    answer.call(self, event);
    all.turn = undefined;
    turn.to = performance.now();
    if (isStep) all.turns.push(turn);
  };
  if (typeof OffscreenCanvas === "undefined") return;
  const put = OffscreenCanvasRenderingContext2D.prototype.putImageData as (...a: unknown[]) => void;
  OffscreenCanvasRenderingContext2D.prototype.putImageData = function (this: unknown, ...args: unknown[]) {
    const { width, height } = args[0] as ImageData;
    if (all.turn) Object.assign(all.turn, { pixels: performance.now(), size: [width, height] });
    put.apply(this, args);
  };
  const transfer = OffscreenCanvas.prototype.transferToImageBitmap;
  OffscreenCanvas.prototype.transferToImageBitmap = function () {
    const bitmap = transfer.call(this);
    if (all.turn) all.turn.bitmap = performance.now();
    return bitmap;
  };
})));

const startAgain = (page: Page) => Promise.all([
  page.evaluate(() => {
    (window as unknown as Watched).sharpWatch = { steps: [], last: 0, usual: 0, gone: 0 };
  }),
  ...page.workers().map(worker => worker.evaluate(() => { (self as unknown as Turning).turns = []; })),
]);

const turned = (page: Page) => page.workers()[0]!.evaluate(() => (self as unknown as Turning).turns);

const watched = (page: Page) => page.evaluate(() => (window as unknown as Watched).sharpWatch);

/** Nothing has been asked for or drawn for a while. */
const isStill = (page: Page) => page.waitForFunction(() => {
  const { steps, last } = (window as unknown as Watched).sharpWatch;
  const step = steps.at(-1);
  // Without a change there is an answer, but nothing is drawn.
  return performance.now() - Math.max(step?.asked ?? 0, last) > (step && !step.drawn ? 2_000 : 300);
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

type Place = { x: number; y: number; width: number; height: number };
type Shot = {
  png: Buffer; clip: Place;
  /** Everything but the canvases that is seen there, and where. */
  things: Record<string, string>;
};

/** What lies over a diagram and is not a part of it: the frame and the handles of what is
 * selected, the frame while something is dragged, and the names of the handles. */
const MARKS = [".scene-selection-overlay", ".scene-line", ".scene-drag-ghost", ".tip"];

/** What the screen shows around a place, without the `MARKS` or with them. */
async function screen(page: Page, [x, y]: [number, number], marks: "without marks" | "with marks"): Promise<Shot> {
  // The page allows no style of others (`style-src 'self'`), so the `style` of a screenshot
  // is not one either. A sheet that a script makes is.
  const left = await page.evaluate(([names, hide]) => {
    if (!hide) return [];
    const sheet = new CSSStyleSheet();
    // A name that is open would stay for a while, and only then go.
    sheet.replaceSync(`#pdfViewport :is(${names}), #pdfViewport :is(${names}) * { opacity: 0 !important; transition: none !important; }`);
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
    return [...document.querySelectorAll(`#pdfViewport :is(${names})`)]
      .filter(el => getComputedStyle(el).opacity !== "0").map(el => el.id || el.className);
  }, [MARKS.join(), marks === "without marks"] as const);
  assert.deepEqual(left, [], "they are not seen");
  const { clip, things } = await page.evaluate(([x, y]) => {
    const canvas = document.querySelector("#engineSharp")!;
    const { left, top, right, bottom } = canvas.getBoundingClientRect();
    const [width, height] = [600, 400];
    const within = (at: number, from: number, to: number) => Math.round(Math.max(from, Math.min(at, to)));
    const clip = { x: within(x! - width / 2, left, right - width), y: within(y! - height / 2, top, bottom - height), width, height };
    const things: Record<string, string> = {};
    const times: Record<string, number> = {};
    for (const el of document.querySelectorAll("body *")) {
      const at = el.getBoundingClientRect();
      const isThere = at.width > 0 && at.height > 0 && at.left < clip.x + width && at.right > clip.x
        && at.top < clip.y + height && at.bottom > clip.y;
      if (!isThere || el.contains(canvas) || el instanceof HTMLCanvasElement) continue;
      if (!el.checkVisibility({ opacityProperty: true, visibilityProperty: true })) continue;
      const own = el.getAttribute("data-line-part") ?? el.getAttribute("data-edge") ?? "";
      const name = `${el.id || el.getAttribute("class") || el.tagName} ${own}`.trim();
      const look = el.matches(":hover") ? ", under the pointer" : "";
      times[name] = (times[name] ?? 0) + 1;
      things[times[name] > 1 ? `${name} (${times[name]})` : name] =
        [at.x, at.y, at.width, at.height].map(px => px.toFixed(2)).join(" ") + look;
    }
    return { clip, things };
  }, [x, y]);
  const png = await page.screenshot({ clip, scale: "device" });
  if (marks === "without marks") {
    await page.evaluate(() => { document.adoptedStyleSheets = document.adoptedStyleSheets.slice(0, -1); });
  }
  return { png, clip, things };
}

/** How many pixels of two screenshots are not the same, by how much, where, and what is there.
 * Nothing if all of them are. With `shows`, that part of both of them can be looked at. */
async function apart(page: Page, before: Shot, after: Shot, shows?: (picture: string) => void): Promise<string> {
  assert.deepEqual(after.clip, before.clip, "it is the same place");
  if (before.png.equals(after.png)) return "";
  type Pixels = { copy: HTMLCanvasElement; w: number; h: number; data: Uint8ClampedArray };
  const found = await page.evaluate(async ([one, two, x, y]) => {
    const [a, b] = await Promise.all([one, two].map(async png => {
      const bytes = Uint8Array.from(atob(png), letter => letter.charCodeAt(0));
      const picture = await createImageBitmap(new Blob([bytes], { type: "image/png" }), { colorSpaceConversion: "none" });
      const copy = document.createElement("canvas");
      [copy.width, copy.height] = [picture.width, picture.height];
      const context = copy.getContext("2d", { willReadFrequently: true })!;
      context.drawImage(picture, 0, 0);
      return { copy, w: copy.width, h: copy.height, data: context.getImageData(0, 0, copy.width, copy.height).data };
    })) as [Pixels, Pixels];
    let [count, most, worst] = [0, 0, 0];
    const box = [a.w, a.h, -1, -1] as [number, number, number, number];
    const [ones, others] = [a, b].map(({ data }) => new Uint32Array(data.buffer)) as [Uint32Array, Uint32Array];
    for (let i = 0; i < a.data.length; i += 4) {
      if (ones[i / 4] === others[i / 4]) continue;
      const off = Math.max(...[0, 1, 2, 3].map(k => Math.abs(a.data[i + k]! - b.data[i + k]!)));
      count += 1;
      if (off > most) [most, worst] = [off, i];
      const [column, row] = [(i / 4) % a.w, Math.floor(i / 4 / a.w)];
      box.splice(0, 4, Math.min(box[0], column), Math.min(box[1], row), Math.max(box[2], column), Math.max(box[3], row));
    }
    const ratio = devicePixelRatio;
    const [column, row] = [(worst / 4) % a.w, Math.floor(worst / 4 / a.w)];
    const [left, top] = [x + column / ratio, y + row / ratio];
    const canvas = document.querySelector<HTMLCanvasElement>("#engineSharp")!;
    const from = canvas.getBoundingClientRect();
    const own = canvas.getContext("2d")!
      .getImageData(Math.floor((left - from.left) * ratio + 0.01), Math.floor((top - from.top) * ratio + 0.01), 1, 1).data;
    // Both, side by side, around the middle of what is not the same.
    const [w, h] = [Math.min(160, a.w), Math.min(160, a.h)];
    const start = (low: number, high: number, side: number, all: number) =>
      Math.max(0, Math.min(Math.round((low + high - side) / 2), all - side));
    const [cx, cy] = [start(box[0], box[2], w, a.w), start(box[1], box[3], h, a.h)];
    const both = document.createElement("canvas");
    [both.width, both.height] = [2 * w, h];
    [a, b].forEach(({ copy }, i) => both.getContext("2d")!.drawImage(copy, cx, cy, w, h, i * w, 0, w, h));
    return {
      count, all: a.w * a.h, most, size: [a.w, a.h, b.w, b.h],
      box: [x + box[0] / ratio, y + box[1] / ratio, x + (box[2] + 1) / ratio, y + (box[3] + 1) / ratio],
      worst: [left, top], colors: [a, b].map(({ data }) => [...data.subarray(worst, worst + 4)].join(" ")), own: [...own].join(" "),
      picture: both.toDataURL(),
    };
  }, [before.png.toString("base64"), after.png.toString("base64"), before.clip.x, before.clip.y] as [string, string, number, number]);
  shows?.(found.picture);
  const names = [...new Set([...Object.keys(before.things), ...Object.keys(after.things)])];
  const other = names.filter(name => before.things[name] !== after.things[name])
    .map(name => `${name}: ${before.things[name] ?? "not there"} -> ${after.things[name] ?? "not there"}`);
  const at = (px: number[]) => px.map(px => px.toFixed(2)).join(" ");
  return `${found.count} of ${found.all} pixels (${found.size.join(" ")}) are not the same, by ${found.most} of 255 at most. They are from ${at(found.box.slice(0, 2))} to ${at(found.box.slice(2))}, in CSS pixels. `
    + `The one at ${at(found.worst)} was ${found.colors[0]} and is ${found.colors[1]}, and the canvas has ${found.own} there. `
    + `What moved, came or went: ${other.join("; ") || "nothing"}. What else is there: ${names.filter(name => before.things[name] === after.things[name]).join(", ") || "nothing"}`;
}

const middle = (times: number[]) => [...times].sort((a, b) => a - b)[Math.floor(times.length / 2)] ?? 0;

/** What a drag feels like: how long each step took from the question to the picture, and how many
 * pictures there were in a second. */
function speed({ steps }: Watch): string {
  const drawn = steps.filter(step => step.drawn);
  const whole = drawn.map(step => step.drawn - step.asked);
  const between = drawn.slice(1).map((step, i) => step.drawn - drawn[i]!.drawn);
  const all = (times: number[]) => times.map(time => time.toFixed(0)).join(" ");
  return `${drawn.length} pictures of ${steps.length} steps of a drag, each ${middle(whole).toFixed(0)} ms from the question to the picture, at most ${Math.max(0, ...whole).toFixed(0)} ms, ${whole.filter(time => time > 150).length} over 150 ms; `
    + (between.length ? `${(1_000 / middle(between)).toFixed(1)} pictures in a second; ` : "")
    + `${all(whole)}; between two pictures ${all(between)}`;
}

/** Where the time of a step goes, in the middle of all steps. The engine looks at its clock when
 * it begins, when it knows which areas changed, and before each canvas it draws on. */
function split({ steps }: Watch, turns: Turn[]): string {
  assert.equal(turns.length, steps.length, "each question is answered once");
  const both = steps.map((step, i) => ({ ...step, ...turns[i]! })).filter(step => step.drawn && step.looks.length > 1);
  const of = (time: (step: (typeof both)[number]) => number) => middle(both.map(time)).toFixed(1);
  const had = (step: (typeof both)[number]) => step.pixels || step.to;
  return `${of(step => step.to - step.from)} ms in the worker: ${of(step => step.looks[1]! - step.from)} until it knows what changed, `
    + `${of(step => had(step) - step.looks[1]!)} to draw that, ${of(step => step.bitmap && step.bitmap - step.pixels)} for the bitmap, `
    + `${of(step => step.to - (step.bitmap || had(step)))} for the answer; ${of(step => step.drawn - step.asked - (step.to - step.from))} ms on the way and on the page. `
    + `${of(step => step.size[0] * step.size[1] / 1e6)} million pixels, ${of(step => step.looks.length)} looks at the clock; the worker each time ${both.map(step => (step.to - step.from).toFixed(0)).join(" ")}`;
}

function staysSharp(seen: Watch, what: string) {
  assert.deepEqual([seen.gone, seen.usual], [0, 0], `${what}: how often the sharp picture was gone, and the usual one was drawn; ${JSON.stringify(seen)}`);
  assert.ok(seen.last > 0, `${what}: it is seen`);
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
  await watchWorker(app.page);
  await workerClock(app.page, "stands");
  await drawAnew(app.page);
  return app;
}

/** The clock by which the worker knows whether something takes too long. It `stands`, so that
 * what is drawn does not depend on how fast the computer is, or is `late` each time the worker
 * looks at it. How long the steps really take is printed. */
const workerClock = (page: Page, how: "stands" | "late") => Promise.all(page.workers().map(worker => worker.evaluate(step => {
  let now = Date.now();
  Date.now = () => {
    (self as unknown as Turning).turn?.looks.push(performance.now());
    return now += step;
  };
}, how === "late" ? 1_000 : 0)));

/** The usual picture took the place of the sharp one. */
const isSoft = (page: Page) => page.waitForFunction(() => {
  const { usual, gone } = (window as unknown as Watched).sharpWatch;
  return usual > 0 && gone > 0;
});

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
    t.diagnostic(`${name}: ${speed(seen)}`);
    t.diagnostic(`${name}: ${split(seen, await turned(page))}`);
    staysSharp(seen, name);
    assert.notEqual(during, rest, `${name}: it is seen while it is dragged`);
    assert.equal(await diagramRev(page), rev, `${name}: the document has nothing of it yet`);
    const shot = await screen(page, pointer, "without marks");
    const marked = await screen(page, pointer, "with marks");

    await page.mouse.up();
    await page.keyboard.up("Alt");
    await isDiagramRev(page, rev + 1);
    assert.equal(await picture(page), during, `${name}: it stays as it was shown`);
    staysSharp(await watched(page), name);
    await drawAnew(page);
    assert.equal(await picture(page), during, `${name}: all of it drawn anew is the same`);
    const other = await apart(page, shot, await screen(page, pointer, "without marks"), picture => t.diagnostic(`${name}: ${picture}`));
    assert.equal(other, "", `${name}: the screen shows the same at rest`);
    // The frame of the drag goes with it.
    assert.equal(await page.locator("#rosoomDragGhost").count(), 0, `${name}: nothing is dragged any more`);
    // The marks may change, as the pointer lets go of one. Said, not demanded.
    t.diagnostic(`${name}, with its marks: ${await apart(page, marked, await screen(page, pointer, "with marks")) || "the same"}`);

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
  await isSoft(page);
  await page.mouse.up();
  await isDiagramRev(page, rev + 1);
  await page.locator(SHARP).waitFor({ state: "attached" });
  await workerClock(page, "stands");
  const after = await picture(page);
  await drawAnew(page);
  assert.equal(await picture(page), after, "it shows the diagram after the drag");
  assert.deepEqual(errors, []);
});

for (const engine of [chromium, firefox, webkit]) {
  test(engine.name() + " who zooms in the middle of a sharp drag gets the right picture at the end", async t => {
    const { page, errors } = await open(t, engine, 1200, 2);
    await chooseShape(page);
    const rest = await picture(page);
    const rev = await diagramRev(page);
    const zoom = () => num(page, "#rosoomEditor", "data-rosoom-zoom");
    const before = await zoom();
    await startAgain(page);
    const box = (await page.locator(SCENE.box).boundingBox())!;
    const pointer: [number, number] = [box.x + box.width / 2 + 60, box.y + box.height / 2 + 80];
    // Alt keeps the grid from pulling at it.
    await page.keyboard.down("Alt");
    await holdAndMove(page, SCENE.box, [60, 80]);
    await page.waitForFunction(() => (window as unknown as Watched).sharpWatch.last > 0);
    staysSharp(await watched(page), "before the zoom");
    await page.keyboard.up("Alt");

    // Every pixel is another one now, so there is the usual picture until the drag is over.
    await page.keyboard.down("Control");
    await page.mouse.wheel(0, -100);
    await page.keyboard.up("Control");
    await page.waitForFunction(
      was => Number(document.querySelector("#rosoomEditor")?.getAttribute("data-rosoom-zoom")) > was, before);
    await isSoft(page);
    await page.keyboard.down("Alt");
    pointer[0] += 40;
    pointer[1] += 30;
    await page.mouse.move(...pointer, { steps: 6 });
    assert.equal(await diagramRev(page), rev, "the document has nothing of it yet");
    await page.mouse.up();
    await page.keyboard.up("Alt");
    await isDiagramRev(page, rev + 1);

    await page.locator(SHARP).waitFor({ state: "attached" });
    const after = await picture(page);
    assert.notEqual(after, rest);
    await drawAnew(page);
    assert.equal(await picture(page), after, "all of it drawn anew is the same");
    // It is zoomed around the pointer, and that still holds the middle of the shape.
    const now = (await page.locator(SCENE.box).boundingBox())!;
    const aside = [now.x + now.width / 2 - pointer[0], now.y + now.height / 2 - pointer[1]];
    assert.ok(now.width > box.width, "it is larger");
    assert.ok(aside.every(by => Math.abs(by) < 2), `the shape is where it was let go: ${aside}`);
    assert.deepEqual(errors, []);
  });
}
