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
import { diagramRev, isDiagramRev, openApp, serve, setLang } from "./diagram-kit.ts";

const SHARP = "#engineSharp:not([hidden])";
const EIGHT_K = { height: 1080, deviceScaleFactor: 4 };
/** The most CSS pixels something may be aside in the sharp picture. */
const APART = 0.1;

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

/** Left, top, right and bottom of the green shape of `markedDrawio`, in CSS pixels of the page. */
const EDGES = [213, 117, 544, 290];

/** How far the middle and the size of something with these `EDGES` are moved because the engine
 * draws an upright or level edge at the nearest quarter of a pixel. The larger the pixels, the
 * more that is: up to 0.1 CSS pixels for each edge in the usual picture. */
function rounding(ratio: number): number[] {
  const [left, top, right, bottom] = EDGES.map(at => Math.round(4 * at * ratio) / 4 / ratio - at) as [number, number, number, number];
  return [(left + right) / 2, (top + bottom) / 2, right - left, bottom - top];
}

/** A green shape without a border and a violet arrow, apart from each other. */
function markedDrawio(): Buffer {
  return Buffer.from(`<mxfile><diagram id="p" name="p"><mxGraphModel pageWidth="1600" pageHeight="900"><root><mxCell id="0"/><mxCell id="1" parent="0"/>`
    + `<mxCell id="s" style="rounded=0;html=1;fillColor=#00a000;strokeColor=none;" vertex="1" parent="1"><mxGeometry x="213" y="117" width="331" height="173" as="geometry"/></mxCell>`
    + `<mxCell id="a" style="endArrow=classic;strokeWidth=4;strokeColor=#c000c0;html=1;" edge="1" parent="1"><mxGeometry relative="1" as="geometry"><mxPoint x="701" y="409" as="sourcePoint"/><mxPoint x="1303" y="757" as="targetPoint"/></mxGeometry></mxCell>`
    + `</root></mxGraphModel></diagram></mxfile>`, "utf8");
}

/** The middle of a color and its width and height in both canvases, in CSS pixels of the page,
 * and in the sharp one as if that were half a CSS pixel further right and down.
 *
 * A pixel on an edge counts for as much of it as has the color. The first pixel with enough of
 * the color says less: the end of a thin slanted line has few, and which of them have enough is
 * not the same with other pixels. */
const placeOf = (page: Page, color: [number, number, number]) => page.evaluate(color => {
  /** How far green is above red and blue, or below: nothing in white, gray and black. */
  const tint = (r: number, g: number, b: number) => g - (r + b) / 2;
  const full = tint(...color);
  const [usual, sharp] = ["engineCanvas", "engineSharp"].map(id => {
    const canvas = document.getElementById(id) as HTMLCanvasElement;
    const { width: w, height: h } = canvas;
    const { data } = canvas.getContext("2d")!.getImageData(0, 0, w, h);
    const part = new Float32Array(w * h);
    for (let i = 0; i < part.length; i++) {
      if (data[4 * i + 3] === 255) part[i] = tint(data[4 * i]!, data[4 * i + 1]!, data[4 * i + 2]!) / full;
    }
    const room = canvas.getBoundingClientRect();
    // As in `surface_size`: the usual canvas has 4 megapixels at most, and its sides are whole.
    const most = id === "engineCanvas" ? Math.sqrt(4 * 1024 * 1024 / (room.width * room.height)) : Infinity;
    const ratio = Math.min(devicePixelRatio, most);
    const measure = (right: number, down: number) => {
      const at = (i: number) => part[i] ?? 0;
      let [all, x, y, xx, yy] = [0, 0, 0, 0, 0];
      for (let row = 0, i = 0; row < h; row++) for (let column = 0; column < w; column++, i++) {
        let has = at(i);
        if (right || down) {
          const above = (1 - right) * at(i - w) + right * at(i - w - 1);
          has = (1 - down) * ((1 - right) * has + right * at(i - 1)) + down * above;
        }
        // Less is a light color of something else.
        if (has < 0.05) continue;
        const cx = column + 0.5;
        const cy = row + 0.5;
        all += has;
        x += has * cx;
        y += has * cy;
        xx += has * cx * cx;
        yy += has * cy * cy;
      }
      [x, y] = [x / all, y / all];
      // A bar of this length would be spread as far.
      const long = (squares: number, middle: number) => Math.sqrt(12 * (squares / all - middle * middle)) / ratio;
      return [room.left + x / ratio, room.top + y / ratio, long(xx, x), long(yy, y)];
    };
    return {
      ratio, place: measure(0, 0), aside: id === "engineSharp" ? measure(ratio / 2 % 1, ratio / 2 % 1) : [],
      // What is missing in the canvas, or too much, as its sides are whole.
      rest: [room.width * ratio - w, room.height * ratio - h],
    };
  });
  return { usual: usual!, sharp: sharp! };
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
    at: [px(at.left), px(at.top)], from: [px(room.left), px(room.top)],
    place: [px(at.width), px(at.height)], room: [px(room.width), px(room.height)],
    seen: getComputedStyle(usual!).opacity, ratio: devicePixelRatio,
  };
});

/** Every pixel of the screen that is wholly in the place has its own in the canvas. */
async function hasEveryPixel(page: Page, t: TestContext) {
  const { sharp, usual, place, room, at, from, seen, ratio } = await sizes(page);
  t.diagnostic(`canvas ${sharp.join("x")} instead of ${usual.join("x")}, ${Math.round(100 * usual[0]! / room[0]!)} % per side; the place starts at ${from.join(" ")} of the screen`);
  for (const side of [0, 1]) {
    const first = Math.ceil(from[side]! - 0.01);
    assert.equal(sharp[side], Math.floor(from[side]! + room[side]! + 0.01) - first, `${sharp} from ${from}, ${room}`);
    assert.ok(Math.abs(at[side]! - first) < 0.1, `it starts at ${at} of the screen, not at a whole pixel`);
    // Browsers move a canvas to a pixel of CSS or to one of the screen. Here that is the same.
    for (const edge of [from[side]!, from[side]! + room[side]!]) {
      for (const px of [edge, edge / ratio]) assert.ok(Math.abs(px - Math.round(px)) < 0.05, `the place is ${room} from ${from}, not at whole pixels`);
    }
    assert.ok(Math.abs(place[side]! - sharp[side]!) < 0.1, `${sharp} are shown in ${place}`);
    assert.ok(usual[side]! < sharp[side]!);
  }
  assert.equal(seen, "0", "the usual picture does not shine through");
}

/** What the screen shows where four parts meet is the canvas, pixel by pixel. */
async function isOnTheScreen(page: Page) {
  const spot = await page.evaluate(() => {
    const canvas = document.querySelector<HTMLCanvasElement>("#engineSharp")!;
    const ratio = devicePixelRatio;
    const { left, top } = canvas.getBoundingClientRect();
    // The edges between the parts, as the page cuts them.
    const cut = (all: number, most: number) => {
      const parts = Math.ceil(all / most);
      return Math.floor(all * Math.floor(parts / 2) / parts);
    };
    // Every fourth CSS pixel is a whole one of the screen, also with 1.5 or 1.25 to each.
    const near = (start: number, at: number) => 4 * Math.floor((start + at / ratio) / 4) - 60;
    const [x, y] = [near(left, cut(canvas.width, 2048)), near(top, cut(canvas.height, 1024))];
    return {
      clip: { x, y, width: 120, height: 120 }, side: 120 * ratio, from: [left * ratio, top * ratio],
      at: [x * ratio - Math.round(left * ratio), y * ratio - Math.round(top * ratio)],
    };
  });
  const shot = (await page.screenshot({ clip: spot.clip, scale: "device" })).toString("base64");
  const seen = await page.evaluate(async ([shot, side, x, y]) => {
    const bytes = Uint8Array.from(atob(shot), letter => letter.charCodeAt(0));
    const picture = await createImageBitmap(new Blob([bytes], { type: "image/png" }));
    const copy = document.createElement("canvas");
    [copy.width, copy.height] = [picture.width, picture.height];
    const context = copy.getContext("2d")!;
    context.drawImage(picture, 0, 0);
    const screen = context.getImageData(0, 0, side, side).data;
    const canvas = document.querySelector<HTMLCanvasElement>("#engineSharp")!;
    const drawn = canvas.getContext("2d")!.getImageData(x, y, side, side).data;
    /** The pixels that are not the same, where they are, and by how much at most, when the
     * screen is thought to be so many pixels aside. The outermost `edge` rows are left out. */
    const compare = (right: number, down: number, edge: number) => {
      const found = { other: 0, box: [side, side, -1, -1], most: 0 };
      for (let row = edge; row < side - edge; row++) for (let column = edge; column < side - edge; column++) {
        const [a, b] = [(row * side + column) * 4, ((row + down) * side + column + right) * 4];
        const off = Math.max(...[0, 1, 2].map(k => Math.abs(drawn[a + k]! - screen[b + k]!)));
        found.most = Math.max(found.most, off);
        if (drawn[a + 3] === 255 && off <= 3) continue;
        found.other += 1;
        found.box = [Math.min(found.box[0]!, column), Math.min(found.box[1]!, row), Math.max(found.box[2]!, column), Math.max(found.box[3]!, row)];
      }
      return found;
    };
    const here = compare(0, 0, 2);
    let ink = 0;
    for (let i = 0; i < drawn.length; i += 4) if (drawn[i]! + drawn[i + 1]! + drawn[i + 2]! < 700) ink += 1;
    // Which of these it is, if they differ: moved, or something on top.
    const steps = [-4, -3, -2, -1, 0, 1, 2, 3, 4];
    const aside = here.other ? steps.flatMap(down => steps.map(right => ({ right, down, other: compare(right, down, 4).other })))
      .sort((a, b) => a.other - b.other).slice(0, 5).map(({ right, down, other }) => `${right},${down}: ${other}`) : [];
    const at = canvas.getBoundingClientRect();
    const middle = [0, 1].map(k => (here.box[k]! + here.box[k + 2]!) / 2);
    const top = document.elementsFromPoint(at.left + (x + middle[0]!) / devicePixelRatio, at.top + (y + middle[1]!) / devicePixelRatio)
      .slice(0, 4).map(el => el.id || el.className || el.tagName);
    return { size: [picture.width, picture.height], ink, ...here, aside, top };
  }, [shot, spot.side, ...spot.at] as [string, number, number, number]);
  assert.deepEqual(seen.size, [spot.side, spot.side]);
  assert.ok(seen.ink > 200, `something is drawn there: ${seen.ink}`);
  assert.equal(seen.other, 0, `pixels of the screen that are not the ones of the canvas: ${JSON.stringify({ ...seen, ...spot })}`);
}

type Times = { parts: number[]; ends: number[]; edits: number[]; drawn: number[]; patched: number[]; middle: number };

/** As when somebody goes to another tab and comes back: there is no sharp picture any more, and
 * then there is a new one. */
const comeBack = () => {
  for (const hidden of [true, false]) {
    Object.defineProperty(document, "hidden", { configurable: true, value: hidden });
    document.dispatchEvent(new Event("visibilitychange"));
  }
};

/** Writes down how long an edit at rest, each part and a whole sharp picture take, and an edit
 * that is made while the second part is drawn. */
async function writeTimes(page: Page, t: TestContext, screen: string) {
  await page.evaluate(() => {
    const all = window as unknown as Times;
    Object.assign(all, { parts: [], ends: [], edits: [], drawn: [], patched: [], middle: 0 });
    const post = Worker.prototype.postMessage;
    Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
      // As in `holdWorker`: 40 and 12 is a part of a sharp picture.
      const [asked, scene] = new Uint8Array((args[0] as { header?: ArrayBuffer }).header ?? []).subarray(34);
      if (asked === 40 && scene === 12) {
        all.parts.push(performance.now());
        if (all.middle < 0 && all.parts.length === 2) {
          setTimeout(() => {
            all.middle = performance.now();
            document.querySelector<HTMLElement>("#rosoomAddRect")!.click();
          });
        }
      }
      (post as (...a: unknown[]) => void).apply(this, args);
    } as typeof post;
    // The usual picture comes in one of these two ways.
    for (const way of ["drawImage", "putImageData"] as const) {
      const draw = CanvasRenderingContext2D.prototype[way] as unknown as (...a: unknown[]) => void;
      Object.assign(CanvasRenderingContext2D.prototype, {
        [way](this: CanvasRenderingContext2D, ...args: unknown[]) {
          draw.apply(this, args);
          if (this.canvas.id === "engineCanvas") all.drawn.push(performance.now());
          if (this.canvas.id === "engineSharp") all.patched.push(performance.now());
        },
      });
    }
    const canvas = document.querySelector<HTMLCanvasElement>("#engineSharp")!;
    new MutationObserver(() => { if (!canvas.hidden) all.ends.push(performance.now()); })
      .observe(canvas, { attributeFilter: ["hidden"] });
    // The number is written more than once for one edit.
    const editor = document.querySelector("#rosoomEditor")!;
    let rev = editor.getAttribute("data-rosoom-rev");
    new MutationObserver(() => {
      const now = editor.getAttribute("data-rosoom-rev");
      if (now !== rev) all.edits.push(performance.now());
      rev = now;
    }).observe(editor, { attributeFilter: ["data-rosoom-rev"] });
  });
  const clear = (middle: number) => page.evaluate(middle => {
    Object.assign(window, { parts: [], ends: [], edits: [], drawn: [], patched: [], middle });
  }, middle);
  const ms = (from: number, to: number) => Math.round(to - from);

  // It is drawn into the picture there is. A shape comes, goes and comes again: the first time
  // is just after the document was opened, and says little about the others.
  const [taken, sharply] = [[] as number[], [] as number[]];
  for (const button of ["#rosoomAddRect", "#rosoomUndo", "#rosoomAddRect", "#rosoomUndo", "#rosoomAddRect"]) {
    await page.locator(`${button}:enabled`).waitFor();
    await clear(0);
    const made = await page.evaluate(button => {
      const now = performance.now();
      document.querySelector<HTMLElement>(button)!.click();
      return now;
    }, button);
    const edit = await (await page.waitForFunction(() => {
      const { edits, patched, drawn, ends } = window as unknown as Times;
      return edits[0] && patched[0] ? { taken: edits[0], sharp: patched[0], others: drawn.length + ends.length } : false;
    })).evaluate(found => found as { taken: number; sharp: number; others: number });
    assert.equal(edit.others, 0, "there is no other picture for it");
    taken.push(ms(made, edit.taken));
    sharply.push(ms(made, edit.sharp));
  }
  t.diagnostic(`${screen}: five edits at rest are taken after ${taken.join(" ")} ms and in the sharp picture after ${sharply.join(" ")} ms`);

  // All of it again.
  await clear(0);
  await page.evaluate(comeBack);
  const { usual, sharp, parts } = await (await page.waitForFunction(() => {
    const { parts, ends, drawn } = window as unknown as Times;
    const sharp = parts[0] && ends.find(at => at >= parts[0]!);
    // What the sharp picture had is kept on the usual canvas first.
    const usual = parts[0] && drawn.findLast(at => at <= parts[0]!);
    return sharp && usual ? { usual, sharp, parts } : false;
  })).evaluate(found => found as { usual: number; sharp: number; parts: number[] });
  const each = parts.map((from, i) => ms(from, parts[i + 1] ?? sharp));
  t.diagnostic(`${screen}: ${parts.length} parts in ${ms(parts[0]!, sharp)} ms, each ${each.join(" ")} ms; sharp ${ms(usual, sharp)} ms after the usual picture, with 150 ms of rest`);

  // And an edit while its second part is drawn, with a sharp picture after it.
  await clear(-1);
  await page.evaluate(comeBack);
  const second = await (await page.waitForFunction(() => {
    const { ends, edits, drawn, middle } = window as unknown as Times;
    if (middle <= 0) return false;
    const taken = edits.find(at => at >= middle);
    // The number may come before the picture or after it.
    const usual = drawn.find(at => at >= middle);
    const isSharp = taken && usual && ends.some(at => at >= Math.max(taken, usual));
    return isSharp ? { made: middle, taken, usual } : false;
  })).evaluate(found => found as { made: number; taken: number; usual: number });
  t.diagnostic(`${screen}: an edit while the second part is drawn is taken after ${ms(second.made, second.taken)} ms and on the usual canvas after ${ms(second.made, second.usual)} ms`);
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
  const note = () => {
    if (canvas.hidden) return;
    const name = all.nameSharp();
    if (all.shown.at(-1) !== name) all.shown.push(name);
  };
  new MutationObserver(note).observe(canvas, { attributeFilter: ["hidden"] });
  // Changes are drawn into it, several areas in one step.
  let waits = false;
  for (const way of ["drawImage", "putImageData"] as const) {
    const draw = CanvasRenderingContext2D.prototype[way] as unknown as (...a: unknown[]) => void;
    Object.assign(CanvasRenderingContext2D.prototype, {
      [way](this: CanvasRenderingContext2D, ...args: unknown[]) {
        draw.apply(this, args);
        if (this.canvas !== canvas || waits) return;
        waits = true;
        queueMicrotask(() => { waits = false; note(); });
      },
    });
  }
});

const shown = (page: Page, count: number) => page.waitForFunction(count => {
  const { shown } = window as unknown as { shown: string[] };
  return shown.length >= count && !document.querySelector<HTMLCanvasElement>("#engineSharp")!.hidden && shown;
}, count).then(found => found.jsonValue() as Promise<string[]>);

for (const engine of [chromium, firefox, webkit]) {
  test(engine.name() + " a diagram that rests on a 4K screen has every pixel of it, and never an old one", async t => {
    const { page, errors } = await openOn(t, engine, { height: 1200, deviceScaleFactor: 2 });
    await page.locator(SHARP).waitFor({ state: "attached" });
    await writeTimes(page, t, "4K");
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

for (const engine of [chromium, firefox, webkit]) for (const [ratio, width, height] of [[1.5, 2560, 1440], [1.25, 3072, 1728]] as const) {
  test(engine.name() + ` with ${ratio} pixels to a CSS pixel the sharp picture is where the usual one was`, async t => {
    const { page, errors } = await openOn(t, engine, { width, height, deviceScaleFactor: ratio });
    await page.locator(SHARP).waitFor({ state: "attached" });
    await hasEveryPixel(page, t);
    await isOnTheScreen(page);

    // In Arabic the columns beside it change sides, and the canvas can move without another size.
    for (const lang of ["ar", "en"]) {
      const { from, room } = await sizes(page);
      await setLang(page, lang);
      // It is measured with the next picture of the screen.
      await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
      await page.locator(SHARP).waitFor({ state: "attached" });
      const now = await sizes(page);
      t.diagnostic(`${lang}: from ${from.join(" ")} to ${now.from.join(" ")} of the screen, ${room.join("x")} and now ${now.room.join("x")}`);
      await hasEveryPixel(page, t);
      await isOnTheScreen(page);
    }

    await page.locator("#fileInput").setInputFiles({
      name: "marks.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: markedDrawio(),
    });
    await page.locator('#rosoomEditor[data-rosoom-nodes="1"]').waitFor();
    await page.locator(SHARP).waitFor({ state: "attached" });
    for (const [what, color] of [["shape", [0, 160, 0]], ["arrow", [192, 0, 192]]] as const) {
      const { usual, sharp } = await placeOf(page, [...color]);
      // A slanted line crosses pixels at every part of them, so nothing is left of it there.
      const [usually, sharply] = [usual, sharp].map(({ ratio }) => what === "shape" ? rounding(ratio) : [0, 0, 0, 0]) as [number[], number[]];
      const off = (from: number[]) => usual.place.map((at, i) => at - usually[i]! - (from[i]! - sharply[i]!));
      const [found, moved] = [off(sharp.place), off(sharp.aside)];
      const say = (all: number[]) => all.map(at => at.toFixed(3)).join(" ");
      const all = `${what}: middle and size ${say(usual.place)} and ${say(sharp.place)}, so ${say(found)} apart; half a CSS pixel aside it would be ${say(moved)}; edges moved by ${say(usually)} and ${say(sharply)}; rounded ${say(usual.rest)} and ${say(sharp.rest)}`;
      t.diagnostic(all);
      assert.ok(sharp.place[2]! > 100 && sharp.place[3]! > 50, all);
      // As large as in the file: a page that is not shown in its own size has other edges.
      if (what === "shape") assert.ok([2, 3].every(i => Math.abs(sharp.place[i]! - sharply[i]! - (EDGES[i]! - EDGES[i - 2]!)) <= APART), all);
      assert.ok(found.every(by => Math.abs(by) <= APART), all);
      assert.ok(moved.slice(0, 2).every(by => Math.abs(by) > 2 * APART), `it would not be noticed: ${all}`);
      assert.ok([...usual.rest, ...sharp.rest].every(by => Math.abs(by) < 1), `stretched: ${all}`);
    }
    assert.deepEqual(errors, []);
  });
}

type Sizes = { deaf: boolean; observers: number; resizes: number };

/** Lets `screens` keep from the page that something has another size. */
const hearSizes = (page: Page) => page.evaluate(() => {
  const all = window as unknown as Sizes;
  all.observers = 0;
  window.ResizeObserver = class extends ResizeObserver {
    constructor(tell: ResizeObserverCallback) {
      super((entries, observer) => {
        if (all.deaf) all.resizes += 1;
        else tell(entries, observer);
      });
      all.observers += 1;
    }
  };
});

/** Puts the window on a screen with other pixels. Its size in CSS pixels does not change.
 *
 * Only Chromium can do this. It tells a page so with the `change` of its `resolution` query, but
 * here it looks at its queries before it has the new number, and at no time after that. A real
 * screen has no such number of its own. A picture through the same session makes it look again;
 * the event is its own, and nothing in the page is called from here. */
async function screens(page: Page, t: TestContext, height: number) {
  const cdp = await page.context().newCDPSession(page);
  // From here on the page hears of no other size, so that only the `change` can tell it.
  assert.ok(await page.evaluate(() => {
    const all = window as unknown as Sizes;
    all.resizes = 0;
    all.deaf = true;
    window.addEventListener("resize", event => {
      all.resizes += 1;
      event.stopImmediatePropagation();
    }, { capture: true });
    return all.observers > 0;
  }), "`hearSizes` is to be called before a file is opened");
  return async (deviceScaleFactor: number) => {
    await cdp.send("Emulation.setDeviceMetricsOverride", { width: 1920, height, deviceScaleFactor, mobile: false });
    await cdp.send("Page.captureScreenshot", { clip: { x: 0, y: 0, width: 8, height: 8, scale: 1 } });
    const now = await page.evaluate(() => [devicePixelRatio, innerWidth, innerHeight, (window as unknown as Sizes).resizes]);
    t.diagnostic(`now ${now[0]} pixels to a CSS pixel in ${now[1]}x${now[2]}, with ${now[3]} resize events so far, kept from the page`);
    assert.deepEqual(now.slice(0, 3), [deviceScaleFactor, 1920, height]);
  };
}

const noSharp = (page: Page) =>
  page.waitForFunction(() => document.querySelector<HTMLCanvasElement>("#engineSharp")!.width === 0);

for (const engine of [chromium, firefox, webkit]) {
  test(engine.name() + " finds out by itself that the screen has other pixels when the browser does not say so", async t => {
    const { page, errors } = await openOn(t, engine, { height: 1200, deviceScaleFactor: 1 });
    assert.equal(await page.locator(SHARP).count(), 0, "the usual picture has every pixel");
    /** There is only another number, and no event comes with it. */
    const quietly = (ratio: number) => page.evaluate(ratio => {
      Object.defineProperty(window, "devicePixelRatio", { configurable: true, value: ratio });
    }, ratio);
    const isDrawnFor = (ratio: number) => page.waitForFunction(ratio => {
      const [sharp, usual] = ["engineSharp", "engineCanvas"].map(id => document.getElementById(id) as HTMLCanvasElement);
      const every = Math.round(usual!.getBoundingClientRect().width * ratio);
      return ratio === 1 ? usual!.width === every && sharp!.width === 0 : !sharp!.hidden && sharp!.width === every;
    }, ratio);

    // Somebody comes back to the tab.
    await quietly(2);
    await page.evaluate(comeBack);
    await isDrawnFor(2);
    await hasEveryPixel(page, t);

    // Somebody comes back to the window.
    await quietly(1);
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await isDrawnFor(1);

    // It is another one before the sharp picture is begun.
    await quietly(2);
    await page.evaluate(() => {
      const { setTimeout: wait } = window;
      window.setTimeout = ((tell: () => void, ms?: number, ...rest: unknown[]) => wait(() => {
        // The rest before a sharp picture.
        if (ms === 150) Object.defineProperty(window, "devicePixelRatio", { configurable: true, value: 3 });
        tell();
      }, ms, ...rest)) as typeof window.setTimeout;
    });
    await page.evaluate(comeBack);
    await isDrawnFor(3);
    await hasEveryPixel(page, t);
    assert.deepEqual(errors, []);
  });
}

test("chromium a window that goes from a usual screen to a 4K and an 8K one gets sharp, and back", async t => {
  const { page, errors } = await openOn(t, chromium, { height: 1200, deviceScaleFactor: 1 }, hearSizes);
  const screen = await screens(page, t, 1200);
  assert.equal(await page.locator(SHARP).count(), 0, "the usual picture has every pixel");
  let before = 0;
  for (const ratio of [2, 4]) {
    await screen(ratio);
    await page.waitForFunction(before => {
      const canvas = document.querySelector<HTMLCanvasElement>("#engineSharp")!;
      return !canvas.hidden && canvas.width > before;
    }, before);
    await hasEveryPixel(page, t);
    before = (await sizes(page)).sharp[0]!;
  }
  await screen(1);
  await noSharp(page);
  assert.equal((await sizes(page)).seen, "1", "the usual picture is there again");
  assert.deepEqual(errors, []);
});

test("chromium a diagram on an 8K screen, and the window goes to another screen", async t => {
  const { page, errors } = await openOn(t, chromium, EIGHT_K, hearSizes);
  await page.locator(SHARP).waitFor({ state: "attached" });
  await writeTimes(page, t, "8K");
  await hasEveryPixel(page, t);
  await isOnTheScreen(page);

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

  // The same window on a usual screen, and back.
  const screen = await screens(page, t, 1080);
  await screen(1);
  await noSharp(page);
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
