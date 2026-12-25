/**
 * Diagrams on 4K and 8K screens: one that rests has a pixel of its own for each of the screen.
 *
 * The browser has a window of 1920 by 1080 or 1200 CSS pixels with 2 or 4 pixels of the screen
 * to each. Few tests, as every picture is large; what may happen between two parts of a picture
 * is tested without a browser in crates/maktab-web/tests/worker.rs.
 */

import assert from "node:assert/strict";
import { test, type TestContext } from "node:test";
import { chromium, firefox, webkit, type BrowserType, type Page } from "playwright";
import { diagramRev, isDiagramRev, openApp, serve } from "./diagram-kit.ts";

const SHARP = "#engineSharp:not([hidden])";
const EIGHT_K = { height: 1080, deviceScaleFactor: 4 };

/** A page full of arrows and words, with slanted lines from side to side, so that something
 * crosses every edge between two parts. */
function fullDrawio(): Buffer {
  const cells = Array.from({ length: 24 }, (_, i) => {
    const [x, y] = [20 + (i % 6) * 260, 20 + Math.floor(i / 6) * 220];
    return `<mxCell id="n${i}" value="${i % 2 ? "سهم دقيق" : "Sharp arrow"}" style="rounded=1;html=1;fontSize=24;fillColor=#dae8fc;" vertex="1" parent="1"><mxGeometry x="${x}" y="${y}" width="200" height="70" as="geometry"/></mxCell>`
      + `<mxCell id="e${i}" style="endArrow=classic;startArrow=oval;strokeColor=#d6336c;html=1;" edge="1" parent="1"><mxGeometry relative="1" as="geometry"><mxPoint x="${x}" y="${y + 80}" as="sourcePoint"/><mxPoint x="${x + 250}" y="${y + 200}" as="targetPoint"/></mxGeometry></mxCell>`;
  });
  cells.push(...Array.from({ length: 28 }, (_, i) =>
    `<mxCell id="l${i}" style="endArrow=none;strokeColor=#1864ab;html=1;" edge="1" parent="1"><mxGeometry relative="1" as="geometry"><mxPoint x="5" y="${10 + i * 30}" as="sourcePoint"/><mxPoint x="1595" y="${50 + i * 30}" as="targetPoint"/></mxGeometry></mxCell>`));
  return Buffer.from(`<mxfile><diagram id="p" name="p"><mxGraphModel pageWidth="1600" pageHeight="900"><root><mxCell id="0"/><mxCell id="1" parent="0"/>${cells.join("")}</root></mxGraphModel></diagram></mxfile>`, "utf8");
}

/** A green shape without a border and a violet arrow, apart from each other. */
function markedDrawio(): Buffer {
  return Buffer.from(`<mxfile><diagram id="p" name="p"><mxGraphModel pageWidth="1600" pageHeight="900"><root><mxCell id="0"/><mxCell id="1" parent="0"/>`
    + `<mxCell id="s" style="rounded=0;html=1;fillColor=#00a000;strokeColor=none;" vertex="1" parent="1"><mxGeometry x="213" y="117" width="331" height="173" as="geometry"/></mxCell>`
    + `<mxCell id="a" style="endArrow=classic;strokeWidth=4;strokeColor=#c000c0;html=1;" edge="1" parent="1"><mxGeometry relative="1" as="geometry"><mxPoint x="701" y="409" as="sourcePoint"/><mxPoint x="1303" y="757" as="targetPoint"/></mxGeometry></mxCell>`
    + `</root></mxGraphModel></diagram></mxfile>`, "utf8");
}

/** Where a color starts and ends in both canvases, in CSS pixels of the place they are in. */
const placeOf = (page: Page, color: [number, number, number]) => page.evaluate(color => {
  const [usual, sharp] = ["engineCanvas", "engineSharp"].map(id => {
    const canvas = document.getElementById(id) as HTMLCanvasElement;
    const { width: w, height: h } = canvas;
    const { data } = canvas.getContext("2d")!.getImageData(0, 0, w, h);
    const box = [w, h, 0, 0];
    for (let i = 0; i < data.length; i += 4) {
      if (data[i + 3]! < 255 || color.some((part, k) => Math.abs(data[i + k]! - part) > 90)) continue;
      const [x, y] = [(i / 4) % w, Math.floor(i / 4 / w)];
      box[0] = Math.min(box[0]!, x);
      box[1] = Math.min(box[1]!, y);
      box[2] = Math.max(box[2]!, x + 1);
      box[3] = Math.max(box[3]!, y + 1);
    }
    const room = canvas.getBoundingClientRect();
    return { box: box.map((at, i) => at * (i % 2 ? room.height / h : room.width / w)), pixel: room.width / w };
  });
  return { usual: usual!.box, sharp: sharp!.box, pixel: usual!.pixel };
}, color);

type Screen = { width?: number; height: number; deviceScaleFactor: number };

async function openOn(t: TestContext, engine: BrowserType, screen: Screen, before?: (page: Page) => Promise<unknown>) {
  const { origin } = await serve(t);
  const browser = await engine.launch();
  t.after(() => browser.close());
  const app = await openApp(browser, origin, false, {
    viewport: { width: screen.width ?? 1920, height: screen.height }, deviceScaleFactor: screen.deviceScaleFactor,
  });
  await before?.(app.page);
  await app.page.locator("#fileInput").setInputFiles({
    name: "arrows.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: fullDrawio(),
  });
  await app.page.locator('#rosoomEditor[data-rosoom-nodes="24"]').waitFor();
  return app;
}

/** The sizes of the two canvases, and of the place they are in, in pixels of the screen. */
const sizes = (page: Page) => page.evaluate(() => {
  const [sharp, usual] = ["engineSharp", "engineCanvas"].map(id => document.getElementById(id) as HTMLCanvasElement);
  const [at, room] = [sharp!.getBoundingClientRect(), usual!.getBoundingClientRect()];
  const px = (css: number) => css * devicePixelRatio;
  return {
    sharp: [sharp!.width, sharp!.height], usual: [usual!.width, usual!.height],
    place: [px(at.width), px(at.height)], room: [px(room.width), px(room.height)],
    seen: getComputedStyle(usual!).opacity,
  };
});

/** Every pixel of the screen has its own in the canvas. */
async function hasEveryPixel(page: Page, t: TestContext) {
  const { sharp, usual, place, room, seen } = await sizes(page);
  t.diagnostic(`canvas ${sharp.join("x")} instead of ${usual.join("x")}, ${Math.round(100 * usual[0]! / room[0]!)} % per side`);
  for (const side of [0, 1]) {
    assert.ok(room[side]! - sharp[side]! < 1.01 && sharp[side]! <= room[side]! + 0.01, `${sharp} of ${room}`);
    assert.ok(Math.abs(place[side]! - sharp[side]!) < 0.05, `${sharp} are shown in ${place}`);
    assert.ok(usual[side]! < sharp[side]!);
  }
  assert.equal(seen, "0", "the usual picture does not shine through");
}

/** What the screen shows where four parts meet is the canvas, pixel by pixel. */
async function isOnTheScreen(page: Page) {
  const [side, clip] = await page.evaluate(() => {
    const canvas = document.querySelector<HTMLCanvasElement>("#engineSharp")!;
    const { left, top } = canvas.getBoundingClientRect();
    // The edges between the parts, as the page cuts them.
    const cut = (all: number, most: number) => {
      const parts = Math.ceil(all / most);
      return Math.floor(all * Math.floor(parts / 2) / parts);
    };
    const meet = [cut(canvas.width, 2048), cut(canvas.height, 1024)].map(at => Math.floor(at / 12) * 12 - 120) as [number, number];
    Object.assign(window, { meet });
    const px = 1 / devicePixelRatio;
    return [240, { x: left + meet[0] * px, y: top + meet[1] * px, width: 240 * px, height: 240 * px }] as const;
  });
  const shot = (await page.screenshot({ clip, scale: "device" })).toString("base64");
  const seen = await page.evaluate(async ([shot, side]) => {
    const bytes = Uint8Array.from(atob(shot), letter => letter.charCodeAt(0));
    const picture = await createImageBitmap(new Blob([bytes], { type: "image/png" }));
    const copy = document.createElement("canvas");
    [copy.width, copy.height] = [picture.width, picture.height];
    const context = copy.getContext("2d")!;
    context.drawImage(picture, 0, 0);
    const screen = context.getImageData(0, 0, side, side).data;
    const [x, y] = (window as unknown as { meet: [number, number] }).meet;
    const canvas = document.querySelector<HTMLCanvasElement>("#engineSharp")!;
    const drawn = canvas.getContext("2d")!.getImageData(x, y, side, side).data;
    let [other, ink] = [0, 0];
    for (let i = 0; i < drawn.length; i += 4) {
      const off = (k: number) => Math.abs(drawn[i + k]! - screen[i + k]!);
      if (drawn[i + 3] !== 255 || Math.max(off(0), off(1), off(2)) > 3) other += 1;
      if (drawn[i]! + drawn[i + 1]! + drawn[i + 2]! < 700) ink += 1;
    }
    return { size: [picture.width, picture.height], other, ink };
  }, [shot, side] as const);
  assert.deepEqual(seen.size, [side, side]);
  assert.ok(seen.ink > 200, `something is drawn there: ${seen.ink}`);
  assert.equal(seen.other, 0, "pixels of the screen that are not the ones of the canvas");
}

/** Name every sharp picture that is shown from now on, the same one with the same name. */
const watchSharp = (page: Page) => page.evaluate(() => {
  const canvas = document.querySelector<HTMLCanvasElement>("#engineSharp")!;
  const all = window as unknown as { shown: string[]; nameSharp: () => string };
  all.nameSharp = () => {
    const { data } = canvas.getContext("2d")!.getImageData(0, 0, canvas.width, canvas.height);
    return String(new Uint32Array(data.buffer).reduce((sum, pixel) => (Math.imul(sum, 31) + pixel) | 0, 7));
  };
  all.shown = [all.nameSharp()];
  new MutationObserver(() => {
    if (canvas.hidden) return;
    const name = all.nameSharp();
    if (all.shown.at(-1) !== name) all.shown.push(name);
  })
    .observe(canvas, { attributeFilter: ["hidden"] });
});

const shown = (page: Page, count: number) => page.waitForFunction(count => {
  const { shown } = window as unknown as { shown: string[] };
  return shown.length >= count && !document.querySelector<HTMLCanvasElement>("#engineSharp")!.hidden && shown;
}, count).then(found => found.jsonValue() as Promise<string[]>);

for (const engine of [chromium, firefox, webkit]) {
  test(engine.name() + " a diagram that rests on a 4K screen has every pixel of it, and never an old one", async t => {
    const { page, errors } = await openOn(t, engine, { height: 1200, deviceScaleFactor: 2 });
    await page.locator(SHARP).waitFor({ state: "attached" });
    await hasEveryPixel(page, t);
    await isOnTheScreen(page);

    // An edit and its undo: each is shown once it is complete, and nothing else is.
    await watchSharp(page);
    const rev = await diagramRev(page);
    await page.locator("#rosoomAddRect").click();
    await isDiagramRev(page, rev + 1);
    const [first, second] = await shown(page, 2);
    assert.notEqual(second, first, "the new shape is there");
    await page.locator("#rosoomUndo").click();
    await isDiagramRev(page, rev + 2);
    const pictures = await shown(page, 3);
    assert.deepEqual(pictures, [first, second, first]);
    assert.deepEqual(errors, []);
  });
}

for (const engine of [chromium, firefox, webkit]) {
  test(engine.name() + " with 1.5 pixels to a CSS pixel the sharp picture is where the usual one was", async t => {
    const { page, errors } = await openOn(t, engine, { width: 2560, height: 1440, deviceScaleFactor: 1.5 });
    await page.locator(SHARP).waitFor({ state: "attached" });
    await hasEveryPixel(page, t);
    await isOnTheScreen(page);

    await page.locator("#fileInput").setInputFiles({
      name: "marks.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: markedDrawio(),
    });
    await page.locator('#rosoomEditor[data-rosoom-nodes="1"]').waitFor();
    await page.locator(SHARP).waitFor({ state: "attached" });
    for (const [what, color] of [["shape", [0, 160, 0]], ["arrow", [192, 0, 192]]] as const) {
      const { usual, sharp, pixel } = await placeOf(page, [...color]);
      assert.ok(sharp[2]! - sharp[0]! > 100 && sharp[3]! - sharp[1]! > 50, `the ${what} is there: ${sharp}`);
      for (const side of [0, 1, 2, 3]) {
        assert.ok(Math.abs(usual[side]! - sharp[side]!) <= pixel + 0.01, `${what}: ${usual} and ${sharp}, a pixel is ${pixel}`);
      }
    }
    assert.deepEqual(errors, []);
  });
}

test("chromium a diagram on an 8K screen, and the window goes to another screen", async t => {
  const { page, errors } = await openOn(t, chromium, EIGHT_K);
  await page.locator(SHARP).waitFor({ state: "attached" });
  await hasEveryPixel(page, t);
  await isOnTheScreen(page);

  // How long it takes from the end of an edit, for the record.
  await watchSharp(page);
  const rev = await diagramRev(page);
  const from = Date.now();
  await page.locator("#rosoomAddRect").click();
  await isDiagramRev(page, rev + 1);
  const edited = Date.now();
  await shown(page, 2);
  t.diagnostic(`8K: the edit took ${edited - from} ms, the sharp picture ${Date.now() - edited} ms more, with 150 ms of rest`);

  // A tab that nobody sees keeps no memory for it. On return there is the usual picture first.
  const tab = (hidden: boolean) => page.evaluate(hidden => {
    Object.defineProperty(document, "hidden", { configurable: true, value: hidden });
    document.dispatchEvent(new Event("visibilitychange"));
    const canvas = document.querySelector<HTMLCanvasElement>("#engineSharp")!;
    return [canvas.hidden, canvas.width, getComputedStyle(document.querySelector("#engineCanvas")!).opacity];
  }, hidden);
  assert.deepEqual(await tab(true), [true, 0, "1"]);
  await tab(false);
  await page.locator(SHARP).waitFor({ state: "attached" });
  await hasEveryPixel(page, t);

  // The same window on a usual screen, and back: its size in CSS pixels does not change.
  const cdp = await page.context().newCDPSession(page);
  const screen = (deviceScaleFactor: number) =>
    cdp.send("Emulation.setDeviceMetricsOverride", { width: 1920, height: 1080, deviceScaleFactor, mobile: false });
  await screen(1);
  await page.waitForFunction(() => document.querySelector<HTMLCanvasElement>("#engineSharp")!.width === 0);
  // Two pixels to each would be close to what one picture has.
  await screen(3);
  await page.locator(SHARP).waitFor({ state: "attached" });
  await hasEveryPixel(page, t);
  assert.deepEqual(errors, []);
});

test("chromium a browser that refuses so large a canvas shows a smaller picture, and says nothing", async t => {
  const { page, errors } = await openOn(t, chromium, EIGHT_K, page => page.evaluate(() => {
    // As in Safari on a tablet: there is a canvas, but nothing that is drawn on it stays.
    const all = window as unknown as { most: number };
    all.most = 4096 * 4096;
    const read = CanvasRenderingContext2D.prototype.getImageData;
    CanvasRenderingContext2D.prototype.getImageData = function (...args: Parameters<typeof read>) {
      const { id, width, height } = this.canvas;
      return id === "engineSharp" && width * height > all.most ? new ImageData(args[2], args[3]) : read.apply(this, args);
    } as typeof read;
  }));
  const banners = () => page.locator('[role="alert"]:visible').allInnerTexts();
  const before = await banners();
  await page.locator(SHARP).waitFor({ state: "attached" });
  const { sharp, usual, room } = await sizes(page);
  assert.ok(sharp[0]! * sharp[1]! <= 4096 * 4096 && sharp[0]! > usual[0]! * 1.5, `${sharp} after ${usual} in ${room}`);

  // None at all: the usual picture stays.
  await page.evaluate(() => { (window as unknown as { most: number }).most = 0; });
  await page.setViewportSize({ width: 1900, height: 1060 });
  await page.waitForFunction(() => {
    const canvas = document.querySelector<HTMLCanvasElement>("#engineSharp")!;
    return canvas.hidden && canvas.width === 0 && canvas.style.width === "0px";
  });
  const seen = await page.locator("#engineCanvas").evaluate((el: HTMLCanvasElement) => {
    const { data } = el.getContext("2d")!.getImageData(0, 0, el.width, el.height);
    return [getComputedStyle(el).opacity, data.some(part => part !== 0)];
  });
  assert.deepEqual(seen, ["1", true]);
  assert.deepEqual(await banners(), before);
  assert.deepEqual(errors, []);
});
