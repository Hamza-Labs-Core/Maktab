/** What the canvas shows while something in a diagram is dragged. */
import assert from "node:assert/strict";
import type { Page } from "playwright";
import { holdWorker } from "./scene-kit.ts";

type Drawn = { at: number; picture: string };
type Kept = { name: string; w: number; h: number; pixels: Uint32Array };
type Keeper = { keptPictures: Kept[]; keepPicture: (canvas: HTMLCanvasElement) => string };

/** The page keeps the pixels of what its canvas showed and names each picture. The same pixels
 * in the same size have the same name. They stay in the page: it may not load a picture from a
 * `data:` address, as its security rules allow none. */
const keepsPictures = (page: Page) => page.evaluate(() => {
  const all = window as unknown as Keeper;
  if (all.keptPictures) return;
  all.keptPictures = [];
  all.keepPicture = canvas => {
    const [w, h] = [canvas.width, canvas.height];
    const pixels = w && h
      ? new Uint32Array(canvas.getContext("2d")!.getImageData(0, 0, w, h).data.buffer)
      : new Uint32Array();
    const same = all.keptPictures.findLast(old =>
      old.w === w && old.h === h && old.pixels.every((pixel, i) => pixel === pixels[i]));
    if (same) return same.name;
    const name = `picture ${all.keptPictures.length + 1}, ${w}x${h}${pixels.some(pixel => pixel !== 0) ? "" : ", empty"}`;
    all.keptPictures.push({ name, w, h, pixels });
    return name;
  };
});

/** Keep every picture that is drawn on the canvas from now on, with its time. */
export async function watchPictures(page: Page, keep = true) {
  await keepsPictures(page);
  await page.evaluate(keep => {
    const all = window as unknown as { drawn: Drawn[]; stopDrawn?: () => void };
    all.stopDrawn?.();
    all.drawn = [];
    const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
    const context = canvas.getContext("2d")! as unknown as Record<string, unknown>;
    const names = ["drawImage", "putImageData"];
    for (const name of names) {
      const draw = context[name] as (...args: unknown[]) => unknown;
      context[name] = (...args: unknown[]) => {
        const drew = draw.apply(context, args);
        all.drawn.push({ at: performance.now(), picture: keep ? (window as unknown as Keeper).keepPicture(canvas) : "" });
        return drew;
      };
    }
    // The own properties go, and the ones of every canvas are there again.
    all.stopDrawn = () => names.forEach(name => delete context[name]);
  }, keep);
}

export async function drawnPictures(page: Page): Promise<Drawn[]> {
  return page.evaluate(() => {
    const all = window as unknown as { drawn: Drawn[]; stopDrawn?: () => void };
    all.stopDrawn?.();
    all.stopDrawn = undefined;
    return all.drawn;
  });
}

/** The picture on the canvas, once it has been the same five times in a row and is not `not`. */
export async function settledPicture(page: Page, not = ""): Promise<string> {
  await keepsPictures(page);
  await page.evaluate(() => { (window as any).settled = { last: "", times: 0 }; });
  const picture = await page.waitForFunction(not => {
    const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
    const seen = (window as any).settled as { last: string; times: number };
    const now = (window as unknown as Keeper).keepPicture(canvas);
    seen.times = now === seen.last ? seen.times + 1 : 1;
    seen.last = now;
    return seen.times >= 5 && now !== not ? now : "";
  }, not, { polling: 60 });
  return await picture.jsonValue() as string;
}

/** How many pixels of two pictures are not the same. A picture with nothing on it is a fault. */
export async function otherPixels(page: Page, one: string, two: string): Promise<number> {
  const seen = await page.evaluate(names => {
    const [a, b] = names.map(name => (window as unknown as Keeper).keptPictures.find(kept => kept.name === name));
    if (!a || !b) return -1;
    if (a.w !== b.w || a.h !== b.h) return Number.MAX_SAFE_INTEGER;
    return a.pixels.reduce((sum, pixel, i) => sum + Number(pixel !== b.pixels[i]), 0);
  }, [one, two]);
  assert.ok(seen >= 0 && ![one, two].some(name => name.endsWith("empty")), `a whole page is compared: "${one}" and "${two}"`);
  return seen;
}

/** How many pixels of `now` were `ground` before and stand out from it by 3 to 1 or more. */
export async function clearPixels(page: Page, before: string, now: string, ground: string): Promise<number> {
  return page.evaluate(([before, now, ground]) => {
    const kept = (name: string) => (window as unknown as Keeper).keptPictures.find(kept => kept.name === name)!;
    const light = (red: number, green: number, blue: number) => {
      const [r, g, b] = [red, green, blue].map(v => v / 255)
        .map(v => v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4) as [number, number, number];
      return 0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05;
    };
    const parts = [1, 3, 5].map(i => parseInt(ground!.slice(i, i + 2), 16)) as [number, number, number];
    const page = light(...parts);
    const [a, b] = [kept(before!), kept(now!)].map(({ pixels }) => new Uint8Array(pixels.buffer)) as [Uint8Array, Uint8Array];
    let clear = 0;
    for (let i = 0; i < b.length; i += 4) {
      if (a[i + 3] !== 255 || b[i + 3] !== 255 || parts.some((part, k) => Math.abs(a[i + k]! - part) > 2)) continue;
      const line = light(b[i]!, b[i + 1]!, b[i + 2]!);
      if (Math.max(line, page) / Math.min(line, page) >= 3) clear += 1;
    }
    return clear;
  }, [before, now, ground]);
}

/** A new connector on a dark page is clear against it while it is drawn and after it. */
export async function aNewConnectorIsClearOnADarkPage(page: Page, ground: string) {
  const shapes = page.locator('#rosoomOutlineList [data-target-kind="node"] button');
  const lines = page.locator('#rosoomOutlineList [data-target-kind="edge"] button');
  await page.locator("#rosoomFitPage").click();
  await shapes.last().click();
  await page.locator("#rosoomSelectionOverlay").waitFor();
  await settledPicture(page);
  const goal = (await page.locator("#rosoomSelectionOverlay").boundingBox())!;
  await shapes.first().click();
  await page.locator("#rosoomPortSouth").waitFor();
  const rest = await settledPicture(page);
  const count = await lines.count();
  const rev = await revision(page);
  await page.keyboard.down("Alt");
  await holdAndMove(page, "#rosoomPortSouth", [30, 50]);
  const open = await settledPicture(page, rest);
  const clear = [await clearPixels(page, rest, open, ground)];
  await page.mouse.move(goal.x + goal.width / 2, goal.y + goal.height / 2, { steps: 6 });
  const held = await settledPicture(page, open);
  clear.push(await clearPixels(page, rest, held, ground));
  await watchPictures(page);
  await page.mouse.up();
  await page.keyboard.up("Alt");
  await isAt(page, rev + 1);
  await isDrawnAgain(page);
  const after = await settledPicture(page);
  assert.equal(await otherPixels(page, held, after), 0, "it stays as it was shown");
  assert.equal(await lines.count(), count + 1, "a connector is made");
  assert.ok(clear.every(pixels => pixels > 40), `it is clear against ${ground}: ${clear} pixels`);
}

/** Take hold of the middle of `selector` and move by `by` CSS pixels, without letting go. */
export async function holdAndMove(page: Page, selector: string, by: [number, number], steps = 6) {
  const box = (await page.locator(selector).boundingBox())!;
  const at = [box.x + box.width / 2, box.y + box.height / 2] as const;
  await page.mouse.move(...at);
  await page.mouse.down();
  await page.mouse.move(at[0] + by[0], at[1] + by[1], { steps });
}

/** Three shapes with an Arabic and an English text. A curved, dashed connector with a text
 * and two kinds of ends goes from the first to the second, and a line jumps over it. */
export function wiredDrawio(): Buffer {
  const shape = (id: string, text: string, x: number, y: number) =>
    `<mxCell id="${id}" value="${text}" style="rounded=1;html=1;fontSize=18;fillColor=#dae8fc;strokeColor=#6c8ebf;" vertex="1" parent="1"><mxGeometry x="${x}" y="${y}" width="150" height="70" as="geometry"/></mxCell>`;
  const cells = [
    shape("a", "اعتماد العقد", 60, 60),
    shape("b", "Contract 2", 440, 60),
    shape("c", "Archive", 250, 330),
    `<mxCell id="ab" value="نعم yes" style="curved=1;dashed=1;strokeWidth=4;strokeColor=#d6336c;startArrow=oval;endArrow=classic;html=1;fontSize=14;" edge="1" source="a" target="b" parent="1"><mxGeometry relative="1" as="geometry"/></mxCell>`,
    `<mxCell id="x" value="" style="jumpStyle=arc;jumpSize=12;strokeWidth=2;strokeColor=#2f9e44;html=1;" edge="1" parent="1"><mxGeometry relative="1" as="geometry"><mxPoint x="330" y="20" as="sourcePoint"/><mxPoint x="330" y="300" as="targetPoint"/></mxGeometry></mxCell>`,
  ].join("");
  return Buffer.from(`<mxfile><diagram id="p" name="p"><mxGraphModel pageWidth="850" pageHeight="600"><root><mxCell id="0"/><mxCell id="1" parent="0"/>${cells}</root></mxGraphModel></diagram></mxfile>`, "utf8");
}

/** As many shapes and connectors as the editing tools list on one page. */
export function crowdedDrawio(shapes: number): Buffer {
  const cells = Array.from({ length: shapes }, (_, i) =>
    `<mxCell id="n${i}" value="خطوة Step ${i}" style="rounded=1;html=1;fillColor=#dae8fc;" vertex="1" parent="1"><mxGeometry x="${(i % 25) * 90 + 20}" y="${Math.floor(i / 25) * 80 + 20}" width="66" height="44" as="geometry"/></mxCell>`
    + (i ? `<mxCell id="e${i}" value="" style="curved=1;dashed=${i % 2};html=1;" edge="1" parent="1" source="n${i - 1}" target="n${i}"><mxGeometry relative="1" as="geometry"/></mxCell>` : ""),
  ).join("");
  return Buffer.from(`<mxfile><diagram id="p" name="p"><mxGraphModel pageWidth="2300" pageHeight="1700"><root><mxCell id="0"/><mxCell id="1" parent="0"/>${cells}</root></mxGraphModel></diagram></mxfile>`, "utf8");
}

export const revision = async (page: Page) =>
  Number(await page.locator("#rosoomEditor").getAttribute("data-rosoom-rev"));

/** The page as it is after an edit has been drawn since `watchPictures`. */
export const isDrawnAgain = (page: Page) =>
  page.waitForFunction(() => (window as unknown as { drawn: Drawn[] }).drawn.length > 0);

export const isAt = (page: Page, rev: number) =>
  page.locator(`#rosoomEditor[data-rosoom-rev="${rev}"]`).waitFor();

/** The page during a drag is the one after letting go, to the last pixel: text, connectors
 * and all, and nothing of the page before is left under it. The first shape is selected. */
export async function theDragIsDrawnAsItWillBe(page: Page, lang: string) {
  const rest = await settledPicture(page);
  // Alt keeps the grid and the other shapes from pulling at it.
  for (const [what, handle, by] of [
    ["move", "#rosoomSelectionOverlay", [70, 130]],
    ["resize", "#rosoomResizeHandle", [60, 80]],
    ["turn", "#rosoomRotateHandle", [90, 60]],
    ["connect", "#rosoomPortSouth", "#rosoomOutlineList"],
  ] as const) {
    const rev = await revision(page);
    await page.keyboard.down("Alt");
    if (typeof by === "string") {
      // To the middle of the third shape, below and beside the first one.
      const [from, to] = await page.evaluate(() => {
        const at = document.querySelector("#rosoomSelectionOverlay")!.getBoundingClientRect();
        const port = document.querySelector("#rosoomPortSouth")!.getBoundingClientRect();
        const unit = at.width / 150;
        return [
          [port.x + port.width / 2, port.y + port.height / 2],
          [at.x + (250 + 75 - 60) * unit, at.y + (330 + 10 - 60) * unit],
        ];
      }) as [[number, number], [number, number]];
      await holdAndMove(page, handle, [to[0] - from[0], to[1] - from[1]]);
    } else {
      await holdAndMove(page, handle, [by[0], by[1]]);
    }
    const during = await settledPicture(page, rest);
    assert.ok(await otherPixels(page, rest, during) > 500, `${lang} ${what}: it is seen while it is dragged`);
    assert.equal(await revision(page), rev, `${lang} ${what}: the document has nothing of it yet`);
    await watchPictures(page);
    await page.mouse.up();
    await page.keyboard.up("Alt");
    await isAt(page, rev + 1);
    await isDrawnAgain(page);
    const after = await settledPicture(page);
    assert.equal(await otherPixels(page, during, after), 0, `${lang} ${what}: it stays as it was shown`);
    const between = await drawnPictures(page);
    assert.ok(between.every(({ picture }) => picture !== rest), `${lang} ${what}: it does not jump back`);
    await page.locator("#rosoomUndo:enabled").click();
    await isAt(page, rev + 2);
    assert.equal(await otherPixels(page, rest, await settledPicture(page, after)), 0, `${lang} ${what}: undone`);
    await page.locator('#rosoomOutlineList [data-target-kind="node"] button').first().click();
    await page.locator("#rosoomSelectionOverlay").waitFor();
  }
}

/** A drag that is given up leaves the page as it was: a new connector over an empty place,
 * Escape, and a finger the browser takes away. */
export async function aDragGivenUpLeavesNothing(page: Page) {
  const box = "#rosoomSelectionOverlay";
  const rest = await settledPicture(page);
  const rev = await revision(page);
  const back = async (what: string, from = "") =>
    assert.equal(await otherPixels(page, rest, await settledPicture(page, from)), 0, `${what}: the page is as it was`);

  await holdAndMove(page, "#rosoomPortSouth", [30, 90]);
  const near = await settledPicture(page, rest);
  const { x, y } = (await page.locator("#rosoomPortSouth").boundingBox())!;
  await page.mouse.move(x + 60, y + 170, { steps: 4 });
  const far = await settledPicture(page, near);
  assert.ok(near !== rest && far !== rest, "the new connector is seen before it reaches a shape");
  await page.mouse.up();
  await back("a connector to nowhere", far);

  await holdAndMove(page, box, [80, 120]);
  const moved = await settledPicture(page, rest);
  await page.keyboard.press("Escape");
  await back("Escape", moved);
  await page.mouse.move(x + 90, y + 100, { steps: 3 });
  await page.mouse.up();
  await back("the pointer after Escape");

  const touch = (type: string, by: number) => page.evaluate(([sel, type, by]) => {
    const at = document.querySelector(sel as string)!.getBoundingClientRect();
    const all = window as unknown as { fingerAt?: number[] };
    all.fingerAt = type === "pointerdown" ? [at.x + at.width / 2, at.y + at.height / 2] : all.fingerAt;
    const [x, y] = all.fingerAt!;
    const on = document.elementFromPoint(x!, y!)!;
    on.dispatchEvent(new PointerEvent(type as string, {
      bubbles: true, cancelable: true, pointerId: 9, pointerType: "touch", isPrimary: true, button: 0,
      clientX: x! + (by as number), clientY: y! + (by as number),
    }));
  }, [box, type, by] as const);
  await touch("pointerdown", 0);
  await touch("pointermove", 40);
  await touch("pointermove", 90);
  const taken = await settledPicture(page, rest);
  await touch("pointercancel", 90);
  await back("a finger taken away", taken);
  assert.equal(await revision(page), rev);

  await touch("pointerdown", 0);
  await touch("pointermove", 40);
  await touch("pointermove", 90);
  const during = await settledPicture(page, rest);
  await watchPictures(page);
  await touch("pointerup", 90);
  await isAt(page, rev + 1);
  await isDrawnAgain(page);
  assert.equal(await otherPixels(page, during, await settledPicture(page)), 0, "a finger that lets go");
}

/** The worker is slow, and then it breaks. Neither shows the shape where it was before, and
 * a drag that a new worker knows nothing of is over. */
export async function aSlowOrBrokenWorkerShowsNoOldPlace(page: Page) {
  const box = "#rosoomSelectionOverlay";
  const rest = await settledPicture(page);
  const rev = await revision(page);
  await holdAndMove(page, box, [50, 90]);
  const first = await settledPicture(page, rest);
  const release = await holdWorker(page);
  await watchPictures(page);
  const at = (await page.locator(box).boundingBox())!;
  await page.mouse.move(at.x + at.width / 2 + 40, at.y + at.height / 2 + 30, { steps: 5 });
  await page.mouse.up();
  await twoFrames(page);
  assert.ok(await release() > 1, "a picture and the edit were on their way");
  await isAt(page, rev + 1);
  const landed = await settledPicture(page, first);
  const seen = await drawnPictures(page);
  assert.ok(seen.length > 0 && seen.every(({ picture }) => picture !== rest), "it does not jump back");
  assert.equal(seen.at(-1)!.picture, landed);

  await holdAndMove(page, box, [60, 40]);
  const again = await settledPicture(page, landed);
  await holdWorker(page);
  const now = (await page.locator(box).boundingBox())!;
  await page.mouse.move(now.x + now.width / 2 + 40, now.y + now.height / 2 + 30, { steps: 3 });
  await twoFrames(page);
  await page.evaluate(() => (window as unknown as { __break: () => number }).__break());
  const after = await settledPicture(page, again);
  assert.equal(await otherPixels(page, landed, after), 0, "the new worker shows the document");
  await page.mouse.move(now.x + 5, now.y + 5, { steps: 3 });
  await page.mouse.up();
  await twoFrames(page);
  assert.equal(await otherPixels(page, landed, await settledPicture(page)), 0, "the drag is over");
  assert.equal(await revision(page), rev + 1);
}

const twoFrames = (page: Page) => page.evaluate(() =>
  new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));

/** How fast the picture follows the pointer. `frames` moves, one in each frame of the page. */
export async function howFastItFollows(page: Page, box: string, frames: number) {
  const rest = await settledPicture(page);
  // Each browser has its own number for the mouse.
  await page.evaluate(() => addEventListener("pointerdown", ev => {
    (window as unknown as { mouse: number }).mouse = ev.pointerId;
  }, { capture: true, once: true }));
  await holdAndMove(page, box, [10, 10], 2);
  await settledPicture(page, rest);
  await watchPictures(page, false);
  const begun = await page.evaluate(async ([sel, frames]) => {
    const at = document.querySelector(sel as string)!.getBoundingClientRect();
    const [x, y] = [at.x + at.width / 2, at.y + at.height / 2];
    const begun = performance.now();
    for (let i = 1; i <= (frames as number); i += 1) {
      await new Promise(requestAnimationFrame);
      window.dispatchEvent(new PointerEvent("pointermove", {
        bubbles: true, pointerId: (window as unknown as { mouse: number }).mouse, pointerType: "mouse", isPrimary: true, buttons: 1, altKey: true,
        clientX: x + i, clientY: y + i / 2,
      }));
    }
    return begun;
  }, [box, frames] as const);
  const during = await settledPicture(page, rest);
  const times = (await drawnPictures(page)).map(({ at }) => at);
  const gaps = times.map((at, i) => at - (times[i - 1] ?? begun)).sort((a, b) => a - b);
  return {
    rest,
    during,
    pictures: times.length,
    middle: Math.round(gaps[Math.floor(gaps.length / 2)] ?? 0),
    slowest: Math.round(gaps.at(-1) ?? 0),
  };
}
