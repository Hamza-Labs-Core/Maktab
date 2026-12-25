/** The handles on the ends and bends of a connector in a diagram: mouse, finger and keys. */
import assert from "node:assert/strict";
import type { Page } from "playwright";
import {
  drawnPictures, holdAndMove, isAt, isDrawnAgain, otherPixels, revision, settledPicture, watchPictures,
} from "./drag-kit.ts";
import { holdWorker } from "./scene-kit.ts";

/** Three shapes and three connectors with bends made by hand: curved, rounded and square. */
export function bentDrawio(): Buffer {
  const shape = (id: string, text: string, x: number, y: number) =>
    `<mxCell id="${id}" value="${text}" style="rounded=1;html=1;fontSize=18;fillColor=#dae8fc;strokeColor=#6c8ebf;" vertex="1" parent="1"><mxGeometry x="${x}" y="${y}" width="150" height="70" as="geometry"/></mxCell>`;
  const line = (id: string, style: string, from: string, to: string, points: number[][]) =>
    `<mxCell id="${id}" value="" style="${style}strokeWidth=3;html=1;" edge="1" source="${from}" target="${to}" parent="1"><mxGeometry relative="1" as="geometry"><Array as="points">${points.map(([x, y]) => `<mxPoint x="${x}" y="${y}"/>`).join("")}</Array></mxGeometry></mxCell>`;
  const cells = [
    shape("a", "بداية العقد", 60, 60),
    shape("b", "Contract 2", 540, 60),
    shape("c", "Archive", 300, 420),
    line("curved", "curved=1;strokeColor=#d6336c;", "a", "b", [[300, 40], [420, 180]]),
    line("rounded", "rounded=1;strokeColor=#2f9e44;", "a", "c", [[140, 260], [240, 330]]),
    line("square", "edgeStyle=orthogonalEdgeStyle;rounded=0;strokeColor=#1971c2;", "b", "c", [[660, 300], [375, 300]]),
  ].join("");
  return Buffer.from(`<mxfile><diagram id="p" name="p"><mxGraphModel pageWidth="850" pageHeight="600"><root><mxCell id="0"/><mxCell id="1" parent="0"/>${cells}</root></mxGraphModel></diagram></mxfile>`, "utf8");
}

const ENTRY = '#rosoomOutlineList [data-target-kind="edge"] button';
export const handle = (part: string) => `#rosoomLine .scene-line-handle[data-line-part="${part}"]:not([hidden])`;

/** Select a connector from the list, and wait for its handles. */
export async function chooseLine(page: Page, index: number) {
  await page.locator(ENTRY).nth(index).click();
  await page.waitForFunction(([sel, i]) =>
    document.querySelectorAll(sel as string)[i as number]?.getAttribute("aria-pressed") === "true", [ENTRY, index] as const);
  await linesAre(page, await revision(page));
}

/**
 * The handles are where the document of revision `rev` has them, and the list and the buttons
 * are those of that revision too. Each comes with an answer of its own, and with several edits
 * on their way the handles are a whole picture ahead of the list.
 */
async function linesAre(page: Page, rev: number) {
  await page.locator(`#rosoomLine[data-line-rev="${rev}"]`).waitFor({ state: "attached" });
  await isAt(page, rev);
}

type Mark = { part: string; look: string; x: number; y: number; name: string };

export const marks = (page: Page): Promise<Mark[]> =>
  page.locator("#rosoomLine .scene-line-handle:not([hidden])").evaluateAll(all => all.map(el => ({
    part: el.getAttribute("data-line-part")!,
    look: el.getAttribute("data-look")!,
    x: Number(el.getAttribute("data-x")),
    y: Number(el.getAttribute("data-y")),
    name: el.getAttribute("aria-label") ?? "",
  })));

/** From the middle of a handle to a place on the page of the diagram, in CSS pixels. */
async function wayTo(page: Page, part: string, x: number, y: number): Promise<[number, number]> {
  const from = (await marks(page)).find(mark => mark.part === part)!;
  // How large the page is shown: the two ends are far from each other.
  const unit = await page.evaluate(() => {
    const [a, b] = ["start", "end"].map(part => document.querySelector(`#rosoomLine [data-line-part="${part}"]`)!);
    const [p, q] = [a!.getBoundingClientRect(), b!.getBoundingClientRect()];
    const own = (el: Element, name: string) => Number(el.getAttribute(name));
    return Math.hypot(p.x - q.x, p.y - q.y)
      / Math.hypot(own(a!, "data-x") - own(b!, "data-x"), own(a!, "data-y") - own(b!, "data-y"));
  });
  return [(x - from.x) * unit, (y - from.y) * unit];
}

/** Nothing is dragged any more, and the handles are shown as the document has them. */
const atRest = (page: Page) =>
  page.locator("#rosoomLine[data-line-rev]:not([data-dragging])").waitFor({ state: "attached" });

const same = (a: Mark[], b: Mark[]) => a.length === b.length && a.every((mark, i) =>
  mark.part === b[i]!.part && mark.look === b[i]!.look && Math.abs(mark.x - b[i]!.x) < 0.05 && Math.abs(mark.y - b[i]!.y) < 0.05);

/**
 * Every kind of handle on a curved, a rounded and a square connector: while it is dragged the
 * page is the one after letting go, each is one undo step, and what is saved opens the same.
 */
export async function everyHandleIsDrawnAsItWillBe(page: Page, lang: string, reopen: () => Promise<string>) {
  const kept: Mark[][] = [];
  for (const [index, kind, parts] of [
    [0, "curved", ["bend-0", "leg-1"]],
    [1, "rounded", ["bend-1", "leg-0"]],
    [2, "square", ["level-1"]],
  ] as const) {
    await chooseLine(page, index);
    const before = await marks(page);
    const rest = await settledPicture(page);
    const drags: Array<[string, [number, number] | "shape" | "nowhere"]> = [
      ...parts.map(part => [part, [35, 45]] as [string, [number, number]]),
      ["start", "nowhere"],
      ["end", index === 0 ? "shape" : "nowhere"],
    ];
    for (const [part, to] of drags) {
      const what = `${lang} ${kind} ${part}`;
      const rev = await revision(page);
      const by = to === "shape" ? await wayTo(page, part, 375, 440)
        : to === "nowhere" ? await wayTo(page, part, 480, 380) : to;
      // Alt keeps the grid from pulling at it.
      await page.keyboard.down("Alt");
      await holdAndMove(page, handle(part), by);
      const during = await settledPicture(page, rest);
      assert.ok(await otherPixels(page, rest, during) > 50, `${what}: it is seen while it is dragged`);
      assert.equal(await revision(page), rev, `${what}: the document has nothing of it yet`);
      // The shape it goes to is marked, with its points. The worker tells it.
      if (to === "shape") await page.locator(".scene-line-point").nth(3).waitFor({ state: "attached" });
      assert.equal(await page.locator(".scene-line-goal").count(), to === "shape" ? 1 : 0, `${what}: the shape it goes to is marked`);
      await watchPictures(page);
      await page.mouse.up();
      await page.keyboard.up("Alt");
      await isAt(page, rev + 1);
      await linesAre(page, rev + 1);
      await isDrawnAgain(page);
      const after = await settledPicture(page);
      assert.equal(await otherPixels(page, during, after), 0, `${what}: it stays as it was shown`);
      assert.ok((await drawnPictures(page)).every(({ picture }) => picture !== rest), `${what}: it does not jump back`);
      const now = await marks(page);
      assert.ok(!same(now, before), `${what}: its handles went along`);
      if (to === "shape") assert.match(now.at(-1)!.name, /Archive/);
      if (to === "nowhere") assert.equal(now.find(mark => mark.part === part)!.look, "free", what);
      await page.locator("#rosoomUndo:enabled").click();
      await linesAre(page, rev + 2);
      assert.equal(await otherPixels(page, rest, await settledPicture(page, after)), 0, `${what}: undone in one step`);
      assert.ok(same(await marks(page), before), `${what}: the handles are back`);
    }
    // One of them stays, for the file.
    const rev = await revision(page);
    await holdAndMove(page, handle(parts[0]), [35, 45]);
    await page.mouse.up();
    await linesAre(page, rev + 1);
    kept.push(await marks(page));
  }
  const whole = await settledPicture(page);
  const xml = await reopen();
  assert.equal(xml.match(/<Array [^>]*as="points"/g)?.length, 3, "all bends are in the draw.io file");
  for (const [index, want] of kept.entries()) {
    await chooseLine(page, index);
    const now = await marks(page);
    assert.ok(same(now, want), `${lang} opened again: ${JSON.stringify(now)}, not ${JSON.stringify(want)}`);
  }
  assert.equal(await otherPixels(page, whole, await settledPicture(page)), 0, `${lang}: the file looks the same`);
}

const focused = (page: Page, part: string) => page.locator(handle(part) + ":focus").waitFor();

/** All of it without a mouse, with a name for each handle and a word for each change. */
export async function theKeysDoTheSame(page: Page, words: Record<string, string>) {
  await chooseLine(page, 0);
  const all = await marks(page);
  assert.deepEqual(all.map(({ part }) => part), ["start", "leg-0", "bend-0", "leg-1", "bend-1", "leg-2", "end"]);
  assert.ok(all.every(({ name }) => name.trim()), JSON.stringify(all));
  const number = (text: string, n: number) => words[text]!.replace("{n}", String(n));
  assert.equal(all[2]!.name, number("lineBend", 1));
  assert.equal(all[0]!.name, words.lineAttached!.replace("{end}", words.lineStart!).replace("{shape}", "بداية العقد"));

  // From the page to the first handle, and on with Tab and Page Down.
  await page.locator("#pdfViewport").focus();
  await page.keyboard.press("PageDown");
  await focused(page, "start");
  await page.keyboard.press("PageDown");
  await focused(page, "leg-0");
  await page.keyboard.press("PageDown");
  await focused(page, "bend-0");
  // Faster than the worker, and none is lost.
  const rev = await revision(page);
  const go = await holdWorker(page);
  for (let i = 0; i < 4; i += 1) await page.keyboard.press("ArrowDown");
  await go();
  const now = rev + 4;
  await linesAre(page, now);
  const down = (await marks(page)).find(({ part }) => part === "bend-0")!.y - all[2]!.y;
  assert.ok(Math.abs(down - 40) < 0.05, `four steps of the grid, not ${down}`);
  await focused(page, "bend-0");
  // A middle becomes a bend, and the focus is on the bend.
  await page.keyboard.press("PageDown");
  await focused(page, "leg-1");
  await page.keyboard.press("Shift+ArrowDown");
  await linesAre(page, now + 1);
  await focused(page, "bend-1");
  assert.equal((await marks(page)).filter(({ look }) => look === "bend").length, 3);
  // Where it is now is said.
  const said = page.locator('#rosoomLine [role="status"]');
  const at = (await marks(page)).find(({ part }) => part === "bend-1")!;
  const place = words.linePlace!.replace("{name}", number("lineBend", 2)).split(/\{[xy]\}/);
  await said.getByText(place[0]!).waitFor({ state: "attached" });
  const told = (await said.textContent())!.slice(place[0]!.length).split(place[1]!).map(Number);
  assert.ok(told.length === 2 && Math.abs(told[0]! - at.x) < 0.51 && Math.abs(told[1]! - at.y) < 0.51, `${told}, not ${at.x}, ${at.y}`);
  const bends = async () => (await marks(page)).filter(({ look }) => look === "bend").length;
  await page.keyboard.down("Delete");
  await linesAre(page, now + 2);
  assert.equal(await bends(), 2);
  // As in the app, nothing of the line is selected then. The key that is still down takes
  // out no other bend: the number of the next edit tells it too.
  await page.locator("#pdfViewport:focus").waitFor();
  await page.locator(handle("bend-0")).focus();
  await page.keyboard.down("Delete");
  await page.keyboard.up("Delete");
  await focused(page, "bend-0");
  assert.equal(await bends(), 2);

  // The end: to the other shape, to a point of it, and off it.
  await page.locator(handle("end")).focus();
  await page.keyboard.press("Enter");
  await linesAre(page, now + 3);
  const on = words.lineAttached!.replace("{end}", words.lineEnd!).replace("{shape}", "Archive");
  await said.getByText(on, { exact: true }).waitFor({ state: "attached" });
  await page.keyboard.press("Space");
  await linesAre(page, now + 4);
  assert.match((await marks(page)).at(-1)!.name, /Archive.*1.*\d/);
  await page.keyboard.press("ArrowDown");
  await linesAre(page, now + 5);
  await said.getByText(words.lineFree!.replace("{end}", words.lineEnd!), { exact: true }).waitFor({ state: "attached" });
  await focused(page, "end");
  await page.keyboard.press("Escape");
  await page.locator("#pdfViewport:focus").waitFor();
  // Without a handle in the focus the arrow keys move what can move of the line.
  const was = await marks(page);
  await page.keyboard.press("ArrowRight");
  await linesAre(page, now + 6);
  const moved = await marks(page);
  assert.ok(Math.abs(moved.at(-1)!.x - was.at(-1)!.x - 10) < 0.05, "the free end goes along");
}

/**
 * An arrow key that is held down is one undo step for a shape, a connector, a bend and an end.
 * After a click, another key or another window it starts a new one, although it is still down.
 */
export async function aHeldArrowKeyIsOneStep(page: Page) {
  const shape = page.locator('#rosoomOutlineList [data-target-kind="node"] button').first();
  const stage = page.locator("#pdfViewport");
  // The first time it goes down, and after that it repeats.
  const right = async (times: number) => {
    for (let i = 0; i < times; i += 1) await page.keyboard.down("ArrowRight");
  };
  const undoAll = async () => {
    let steps = 0;
    for (const undo = page.locator("#rosoomUndo"); await undo.isEnabled(); steps += 1) {
      const rev = await revision(page);
      await undo.click();
      await isAt(page, rev + 1);
    }
    return steps;
  };
  const chooseShape = async () => {
    await shape.click();
    await page.locator("#rosoomResizeHandle").waitFor();
    await stage.focus();
  };
  const at = async (part: string) => (await marks(page)).find(mark => mark.part === part)!;

  // The shape has a connector at its right side, which goes along with it.
  for (const what of ["shape", "line", "bend-0", "end"]) {
    await chooseLine(page, 0);
    const before = await marks(page);
    const seen = what === "shape" ? "start" : what === "line" ? "bend-0" : what;
    if (what === "shape") await chooseShape();
    else await (what === "line" ? stage : page.locator(handle(what))).focus();
    const rev = await revision(page);
    await right(8);
    await page.keyboard.up("ArrowRight");
    await isAt(page, rev + 8);
    if (what === "shape") await chooseLine(page, 0);
    await linesAre(page, rev + 8);
    const [was, now] = [before.find(({ part }) => part === seen)!, await at(seen)];
    assert.ok(now.x > was.x + 20, `${what}: it went to the right, from ${was.x} to ${now.x}`);
    assert.equal(await undoAll(), 1, `${what}: one step`);
    if (what === "shape") await chooseLine(page, 0);
    await linesAre(page, rev + 9);
    assert.ok(same(await marks(page), before), `${what}: all of it is taken back`);
  }

  const meanwhile: Array<[string, number, () => Promise<void>]> = [
    ["Shift", 1, () => page.keyboard.press("Shift")],
    ["a click", 2, () => page.locator(handle("bend-0")).click()],
    ["another key", 2, async () => {
      await page.keyboard.press("PageDown");
      await focused(page, "leg-1");
      await page.keyboard.press("PageUp");
      await focused(page, "bend-0");
    }],
    // Nothing is pressed for it: a screen reader can do that.
    ["another handle and back", 2, async () => {
      await page.locator(handle("end")).focus();
      await focused(page, "end");
      await page.locator(handle("bend-0")).focus();
      await focused(page, "bend-0");
    }],
    // The key can be let go there, and nobody tells the page.
    ["another window", 2, () => page.evaluate(() => void window.dispatchEvent(new Event("blur")))],
    ["another tab", 2, () => page.evaluate(() => void document.dispatchEvent(new Event("visibilitychange", { bubbles: true })))],
  ];
  await chooseLine(page, 0);
  for (const [what, steps, act] of meanwhile) {
    await page.locator(handle("bend-0")).focus();
    const [rev, start] = [await revision(page), await at("bend-0")];
    await right(3);
    // What stays one step may not take three seconds on a slow machine.
    if (steps > 1) await linesAre(page, rev + 3);
    await act();
    await right(3);
    await page.keyboard.up("ArrowRight");
    await linesAre(page, rev + 6);
    assert.ok(Math.abs((await at("bend-0")).x - start.x - 60) < 0.05, `${what}: no move is lost`);
    assert.equal(await undoAll(), steps, what);
    await linesAre(page, rev + 6 + steps);
  }

  // Undo takes back all of it while the key is down. The key then starts anew.
  await page.locator(handle("bend-0")).focus();
  const [rev, start] = [await revision(page), await at("bend-0")];
  await right(4);
  await linesAre(page, rev + 4);
  await page.keyboard.press("Control+z");
  await linesAre(page, rev + 5);
  assert.ok(Math.abs((await at("bend-0")).x - start.x) < 0.05, "all of it is taken back");
  await page.locator(handle("bend-0")).focus();
  await right(2);
  await page.keyboard.up("ArrowRight");
  await linesAre(page, rev + 7);
  assert.ok(Math.abs((await at("bend-0")).x - start.x - 20) < 0.05);
  assert.equal(await undoAll(), 1);
}

/** As many edits wait as there is room for. A drag more is not made, and the page says so. */
export async function aDragThatCannotBeSentIsTold(page: Page, words: Record<string, string>) {
  await chooseLine(page, 1);
  const before = await marks(page);
  const rev = await revision(page);
  await page.locator(handle("bend-0")).focus();
  const told = page.locator("#toast.show", { hasText: words.sceneNotDone! });
  const go = await holdWorker(page);
  // One is on its way to the worker, and 64 wait for it.
  for (let i = 0; i < 65; i += 1) await page.keyboard.press(i % 2 ? "ArrowUp" : "ArrowDown");
  assert.equal(await told.count(), 0, "there was room for these");
  await holdAndMove(page, handle("bend-0"), [60, 50]);
  await page.mouse.up();
  await told.waitFor();
  await go();
  await linesAre(page, rev + 65);
  await atRest(page);
  const [was, now] = [before, await marks(page)].map(all => all.find(({ part }) => part === "bend-0")!);
  assert.ok(Math.abs(now!.x - was!.x) < 0.05 && Math.abs(now!.y - was!.y - 10) < 0.05, JSON.stringify([was, now]));
}

/** The page is larger than its window: it moves to the handle that gets the focus. */
export async function theViewGoesToTheFocus(page: Page) {
  await page.locator("#rosoomZoomLevel").selectOption("400");
  await page.locator('#rosoomEditor[data-rosoom-zoom="400"]').waitFor();
  await page.locator("#pdfViewport").focus();
  await page.keyboard.press("PageDown");
  await focused(page, "start");
  const seen: string[] = [];
  const places: string[] = [];
  do {
    // The middle of the handle is in the window.
    await page.waitForFunction(() => {
      const [at, view] = [document.activeElement!, document.querySelector("#engineCanvas")!].map(el => el.getBoundingClientRect());
      const [x, y] = [at!.x + at!.width / 2, at!.y + at!.height / 2];
      return document.activeElement!.classList.contains("scene-line-handle")
        && x >= view!.x && x <= view!.right && y >= view!.y && y <= view!.bottom;
    });
    seen.push(await page.evaluate(() => document.activeElement!.getAttribute("data-line-part")!));
    places.push(JSON.stringify(await page.locator(handle("start")).boundingBox()));
    await page.keyboard.press("PageDown");
    await page.waitForFunction(was => document.activeElement!.getAttribute("data-line-part") !== was, seen.at(-1)!);
  } while (await page.evaluate(() => document.activeElement!.getAttribute("data-line-part")) !== "start" && seen.length < 20);
  assert.deepEqual(seen, (await marks(page)).map(({ part }) => part));
  assert.ok(new Set(places).size > 1, "the page has moved");
}

/** The first of two fingers is on a handle: they zoom the page, and nothing comes of the drag. */
export async function aPinchOnAHandleOnlyZooms(page: Page) {
  const zoom = async () => Number(await page.locator("#rosoomEditor").getAttribute("data-rosoom-zoom"));
  const rev = await revision(page);
  const nodes = page.locator('#rosoomOutlineList [data-target-kind="node"] button');
  for (const [what, on] of [["a bend", handle("bend-0")], ["an end", handle("start")], ["the size", "#rosoomResizeHandle"], ["a port", "#rosoomPortSouth"]] as const) {
    if (on.startsWith("#rosoomLine")) {
      await chooseLine(page, 0);
    } else {
      await nodes.first().click();
      await page.locator(on).waitFor();
    }
    const before = await marks(page);
    const [rest, was] = [await settledPicture(page), await zoom()];
    await page.evaluate(on => {
      const all = window as unknown as { finger: (type: string, id: number, x: number) => void };
      const first = document.querySelector(on)!;
      const at = first.getBoundingClientRect();
      const [x, y] = [at.x + at.width / 2, at.y + at.height / 2];
      const second = document.querySelector("#engineCanvas")!;
      all.finger = (type, id, by) => (id === 21 ? first : second).dispatchEvent(new PointerEvent(type, {
        bubbles: true, cancelable: true, pointerId: id, pointerType: "touch", isPrimary: id === 21, button: 0,
        buttons: type === "pointerup" ? 0 : 1, clientX: x + by, clientY: y + Math.abs(by) / 2,
      }));
      all.finger("pointerdown", 21, 0);
      all.finger("pointermove", 21, 20);
      all.finger("pointermove", 21, 40);
    }, on);
    const during = await settledPicture(page, rest);
    assert.notEqual(during, rest, `${what}: it is dragged`);
    await page.evaluate(() => {
      const { finger } = window as unknown as { finger: (type: string, id: number, x: number) => void };
      finger("pointerdown", 22, 100);
      for (const by of [120, 140, 160]) finger("pointermove", 22, by);
      finger("pointerup", 21, 40);
      finger("pointerup", 22, 160);
    });
    await page.waitForFunction(was => Number(document.querySelector("#rosoomEditor")!.getAttribute("data-rosoom-zoom")) > was, was);
    await settledPicture(page, during);
    assert.equal(await revision(page), rev, `${what}: the diagram is as it was`);
    assert.ok(await page.locator("#rosoomUndo").isDisabled(), what);
    if (before.length) {
      await atRest(page);
      const now = await marks(page);
      assert.ok(before.every(mark => mark.look.startsWith("l") || now.some(({ part, x, y }) => part === mark.part && Math.abs(x - mark.x) < 0.05 && Math.abs(y - mark.y) < 0.05)), what);
    }
    await page.locator("#rosoomZoomLevel").selectOption("100");
    await page.locator('#rosoomEditor[data-rosoom-zoom="100"]').waitFor();
  }
}

/** A finger beside the middle of a handle, Escape, a double click and a worker that breaks. */
export async function aHandleGivenUpOrBrokenIsBack(page: Page) {
  await chooseLine(page, 1);
  const before = await marks(page);
  const rest = await settledPicture(page);
  const rev = await revision(page);
  const size = await page.locator(handle("bend-0")).evaluate(el => {
    const box = el.getBoundingClientRect();
    const [x, y] = [box.x + box.width / 2 + 9, box.y + box.height / 2 - 9];
    return { w: box.width, h: box.height, hit: document.elementFromPoint(x, y) === el, touch: getComputedStyle(el).touchAction };
  });
  assert.ok(size.w >= 24 && size.h >= 24 && size.hit && size.touch === "none", JSON.stringify(size));

  const touch = (type: string, by: number) => page.evaluate(([sel, type, by]) => {
    const all = window as unknown as { fingerAt: [number, number] };
    if (type === "pointerdown") {
      const at = document.querySelector(sel as string)!.getBoundingClientRect();
      all.fingerAt = [at.x + at.width / 2 + 9, at.y + at.height / 2 - 9];
    }
    const [x, y] = all.fingerAt;
    document.elementFromPoint(x, y)!.dispatchEvent(new PointerEvent(type as string, {
      bubbles: true, cancelable: true, pointerId: 9, pointerType: "touch", isPrimary: true, button: 0,
      clientX: x + (by as number), clientY: y + (by as number),
    }));
  }, [handle("bend-0"), type, by] as const);
  await touch("pointerdown", 0);
  await touch("pointermove", 30);
  await touch("pointermove", 60);
  const taken = await settledPicture(page, rest);
  await touch("pointercancel", 60);
  assert.equal(await otherPixels(page, rest, await settledPicture(page, taken)), 0, "a finger taken away");
  await atRest(page);
  assert.ok(same(await marks(page), before));

  await holdAndMove(page, handle("bend-0"), [60, 50]);
  const moved = await settledPicture(page, rest);
  await page.keyboard.press("Escape");
  assert.equal(await otherPixels(page, rest, await settledPicture(page, moved)), 0, "Escape");
  await page.mouse.up();
  assert.equal(await revision(page), rev);

  await touch("pointerdown", 0);
  await touch("pointermove", 30);
  await touch("pointermove", 60);
  await settledPicture(page, rest);
  await touch("pointerup", 60);
  await linesAre(page, rev + 1);
  assert.ok(!same(await marks(page), before), "a finger that lets go");
  const landed = await marks(page);

  // A double click takes the bend out.
  await page.locator(handle("bend-0")).dblclick();
  await linesAre(page, rev + 2);
  assert.equal((await marks(page)).filter(({ look }) => look === "bend").length, 1);
  assert.ok(await page.locator("#sceneText").isHidden(), "and opens no text");
  await page.locator("#rosoomUndo:enabled").click();
  await linesAre(page, rev + 3);
  assert.ok(same(await marks(page), landed));

  // The worker breaks in the middle of a drag. A new one has all that was done.
  const whole = await settledPicture(page);
  await holdAndMove(page, handle("bend-1"), [40, -60]);
  const again = await settledPicture(page, whole);
  await holdWorker(page);
  const at = (await page.locator(handle("bend-1")).boundingBox())!;
  await page.mouse.move(at.x + 30, at.y + 30, { steps: 3 });
  await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
  await page.evaluate(() => (window as unknown as { __break: () => number }).__break());
  assert.equal(await otherPixels(page, whole, await settledPicture(page, again)), 0, "the new worker shows the document");
  await page.mouse.up();
  await linesAre(page, rev + 3);
  assert.ok(same(await marks(page), landed));
}
