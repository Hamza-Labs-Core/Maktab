import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import type { Page } from "playwright";
import { neverEmpty, watchFrames } from "./frames.ts";
import { setLang } from "./nosos-kit.ts";

/** One rounded number the selection box carries, such as `data-node-x`. */
export async function num(page: Page, selector: string, attr: string): Promise<number> {
  return Number(await page.locator(selector).getAttribute(attr));
}

/** Wait until `attr` of `selector` is `value`, give or take `slack`. */
export async function waitNum(page: Page, selector: string, attr: string, value: number, slack = 2) {
  await page.waitForFunction(
    ([sel, name, want, off]) => {
      const raw = document.querySelector(sel as string)?.getAttribute(name as string);
      return raw != null && Math.abs(Number(raw) - (want as number)) <= (off as number);
    },
    [selector, attr, value, slack] as const,
  ).catch(async err => {
    const now = await page.locator(selector).getAttribute(attr).catch(() => null);
    throw new Error(`${selector} ${attr} is ${now}, expected ${value}`, { cause: err });
  });
}

/** Scroll until the drawn page is on the screen, and tell where it is. */
export async function wholePage(page: Page) {
  const canvas = page.locator("#engineCanvas");
  await canvas.evaluate(el => el.scrollIntoView({ block: "center" }));
  return (await canvas.boundingBox())!;
}

/** Drag from the middle of `selector` by CSS pixels, holding `keys`. */
export async function dragBy(
  page: Page,
  selector: string,
  dx: number,
  dy: number,
  { keys = [], button = "left", release = true }: { keys?: string[]; button?: "left" | "right"; release?: boolean } = {},
) {
  await page.locator(selector).scrollIntoViewIfNeeded();
  const box = await page.locator(selector).boundingBox();
  if (!box) throw new Error("nothing to drag at " + selector);
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  for (const key of keys) await page.keyboard.down(key);
  await page.mouse.down({ button });
  await page.mouse.move(x + dx, y + dy, { steps: 5 });
  if (release) await page.mouse.up({ button });
  for (const key of keys) await page.keyboard.up(key);
}

/** Wait until the presenter sees the next slide in the size made for that box, and not only
 * the small picture of the list of slides. */
export async function nextSlideIsShown(page: Page) {
  await page.waitForFunction(() => {
    const canvas = document.querySelector<HTMLCanvasElement>("#presenterNextCanvas");
    if (!canvas?.dataset.slide || canvas.hidden || canvas.hasAttribute("hidden") || canvas.width < 300) return false;
    if (!document.querySelector("#presenterNextLoading")?.hasAttribute("hidden")) return false;
    const { data } = canvas.getContext("2d")!.getImageData(0, 0, canvas.width, canvas.height);
    return new Set(new Uint32Array(data.buffer)).size > 1;
  });
}

/** The name of each handle and the tooltip it points to, for both to be compared. */
export async function handleNames(page: Page, overlay: string) {
  return page.locator(overlay + " button").evaluateAll(buttons =>
    buttons.map(b => ({
      id: b.id,
      label: b.getAttribute("aria-label") ?? "",
      tip: document.getElementById(b.getAttribute("data-tip") ?? "")?.querySelector(".tip-text")?.textContent ?? null,
    })));
}

/** How much ink the text of the first four shapes has on the page the engine drew. */
export async function inkOfFour(page: Page, list: string, box: string) {
  await pictureIsDone(page);
  const ink: number[] = [];
  for (let i = 0; i < 4; i += 1) {
    await page.locator(list).nth(i).click();
    await page.waitForFunction(
      ([sel, i]) => document.querySelectorAll(sel as string)[i as number]?.getAttribute("aria-pressed") === "true",
      [list, i] as const);
    await page.locator(box).waitFor();
    // The page of a diagram can get another size with the selection, and is drawn again.
    await pictureIsDone(page);
    ink.push(await page.evaluate(sel => {
      const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
      const [on, at] = [canvas.getBoundingClientRect(), document.querySelector(sel)!.getBoundingClientRect()];
      const [kx, ky] = [canvas.width / on.width, canvas.height / on.height];
      // The outline of the shape stays out of it.
      const { data } = canvas.getContext("2d")!.getImageData(
        Math.round((at.x - on.x + 6) * kx), Math.round((at.y - on.y + 6) * ky),
        Math.round((at.width - 12) * kx), Math.round((at.height - 12) * ky));
      let sum = 0;
      for (let p = 4; p < data.length; p += 4) sum += Math.abs(data[p + 1]! - data[1]!) / 255;
      return sum;
    }, box));
  }
  assert.ok(ink.every(sum => sum > 100), "every text is drawn: " + ink);
  return ink as [number, number, number, number];
}

/** The canvas has the finished picture of the open file: the same one five times in a row.
 * What a file is called and what it has is known before its picture comes. The page empties the
 * canvas when it opens a file and counts the pictures of each file from 0, so a picture that
 * is there is never one of the file before. */
async function pictureIsDone(page: Page) {
  await page.evaluate(() => { (window as any).donePicture = { last: "", times: 0 }; });
  await page.waitForFunction(() => {
    const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
    const seen = (window as any).donePicture as { last: string; times: number };
    const now = `${canvas.width}x${canvas.height} ${canvas.toDataURL()}`;
    seen.times = now === seen.last ? seen.times + 1 : 1;
    seen.last = now;
    if (seen.times < 5) return false;
    if (!document.querySelector('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])')) return false;
    const { data } = canvas.getContext("2d")!.getImageData(0, 0, canvas.width, canvas.height);
    for (let p = 3; p < data.length; p += 4) if (data[p] === 255) return true;
    return false;
  }, null, { polling: 100 });
}

/** Four boxes hold the same words: Latin and Latin in bold, Arabic and Arabic in bold. The
 * bold ones have clearly more ink on the page the engine drew. */
export async function boldHasMoreInk(page: Page, list: string, box: string) {
  const ink = await inkOfFour(page, list, box);
  const [latin, latinBold, arabic, arabicBold] = ink;
  assert.ok(latinBold > latin * 1.12, "bold Latin has more ink: " + ink);
  assert.ok(arabicBold > arabic * 1.12, "bold Arabic has more ink: " + ink);
}

/** Put the caret in the text of the selected shape on the page, as F2 does. */
export async function openText(page: Page) {
  await page.locator("#pdfViewport").focus();
  await page.keyboard.press("F2");
  await page.locator("#sceneText:focus").waitFor();
  return page.locator("#sceneText");
}

/** Replace the text of the selected shape, on the page. */
export async function typeOver(page: Page, text: string) {
  await (await openText(page)).fill(text);
}

/** Wait until the text being typed lies over `box`, ready to be seen. */
export async function textIsOver(page: Page, box: string) {
  await page.waitForFunction(sel => {
    const frame = document.querySelector<HTMLElement>(".scene-text:not([hidden])");
    const on = document.querySelector(sel)?.getBoundingClientRect();
    if (!frame || !on || frame.style.opacity !== "1") return false;
    const at = frame.getBoundingClientRect();
    return Math.abs(at.x + at.width / 2 - on.x - on.width / 2) < 4
      && Math.abs(at.y + at.height / 2 - on.y - on.height / 2) < 4
      && Math.abs(at.width - on.width) < 6;
  }, box);
}

/** The field is set in the engine's own fonts, which come from its worker. */
export async function fieldHasTheEngineFonts(page: Page) {
  await page.waitForFunction(() => ["Maktab Carlito", "Maktab Noto Naskh Arabic"].every(name =>
    [...document.fonts].some(f => f.family.replace(/["']/g, "") === name && f.status === "loaded")));
  const widths = await page.evaluate(() => {
    const ctx = document.createElement("canvas").getContext("2d")!;
    const width = (font: string, text: string) => {
      ctx.font = "40px " + font;
      return ctx.measureText(text).width;
    };
    return [["Maktab Carlito", "illicit"], ["Maktab Noto Naskh Arabic", "مرحبا"]]
      .map(([name, text]) => [width(`"${name}", monospace`, text!), width("monospace", text!)]);
  });
  for (const [own, other] of widths) assert.notEqual(own, other, "the font is not in use");
  const used = await page.locator("#sceneText").evaluate(el => getComputedStyle(el).fontFamily);
  assert.match(used, /^["']?Maktab Carlito["']?, ["']?Maktab Noto Naskh Arabic/);
}

/** End typing with `leave` and look until the page is drawn again: the text over `box` is
 * in its field, in the copy of the field, or on the page, never nowhere. What the user sees
 * changes only when the field, its copy or the drawing does, so it is looked at after each
 * of these changes, and in every frame too. Frames alone can miss it: a busy machine may
 * show none between leaving the text and the finished page.
 * `inset` keeps the outline of the shape out of the part that is looked at. */
export async function textStaysInSight(page: Page, box: string, inset: number, leave: () => Promise<unknown>) {
  await page.evaluate(([sel, inset]) => {
    const at = document.querySelector(sel as string)!.getBoundingClientRect();
    const edge = inset as number;
    const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
    const drawn = () => {
      const on = canvas.getBoundingClientRect();
      const [kx, ky] = [canvas.width / on.width, canvas.height / on.height];
      const { data } = canvas.getContext("2d")!.getImageData(
        Math.round((at.x - on.x + at.width * edge) * kx),
        Math.round((at.y - on.y + at.height * edge) * ky),
        Math.max(1, Math.round(at.width * (1 - 2 * edge) * kx)),
        Math.max(1, Math.round(at.height * (1 - 2 * edge) * ky)),
      );
      // Letters stand out from the even colour of the shape.
      for (let i = 4; i < data.length; i += 4) {
        const off = Math.abs(data[i]! - data[0]!) + Math.abs(data[i + 1]! - data[1]!) + Math.abs(data[i + 2]! - data[2]!);
        if (off > 150) return true;
      }
      return false;
    };
    const watch = { drawn, frames: 0, looks: 0, gone: 0, copies: [] as string[], states: [] as string[], on: true };
    (window as any).textWatch = watch;
    const field = document.querySelector<HTMLElement>(".scene-text")!;
    const look = () => {
      if (!watch.on) return;
      watch.looks += 1;
      const typed = !field.hidden && field.style.opacity === "1";
      const now = typed ? "field" : document.querySelector(".scene-text-left") ? "copy" : drawn() ? "page" : "nowhere";
      if (now === "nowhere") watch.gone += 1;
      if (watch.states.at(-1) !== now) watch.states.push(now);
    };
    new MutationObserver(all => {
      for (const node of all.flatMap(m => [...m.addedNodes])) {
        if (node instanceof HTMLElement && node.matches(".scene-text-left")) {
          watch.copies.push(node.querySelector("textarea")!.value);
        }
      }
      look();
    }).observe(field.parentElement!, { childList: true });
    new MutationObserver(look).observe(field, { attributes: true, attributeFilter: ["hidden", "style"] });
    // Looked at once the whole picture is drawn, not after each part of it.
    const context = canvas.getContext("2d")! as unknown as Record<string, (...args: unknown[]) => unknown>;
    for (const name of ["drawImage", "putImageData", "clearRect"]) {
      const draw = context[name]!;
      context[name] = (...args) => {
        const drew = draw.apply(context, args);
        queueMicrotask(look);
        return drew;
      };
    }
    look();
    const frame = () => {
      watch.frames += 1;
      look();
      if (watch.on) requestAnimationFrame(frame);
    };
    requestAnimationFrame(frame);
  }, [box, inset] as const);
  // The page is drawn without the text while it is typed, or this would prove nothing.
  // By then the watch has seen a frame with the text in its field.
  await page.waitForFunction(() => !(window as any).textWatch.drawn() && (window as any).textWatch.frames > 0);
  const text = await page.locator("#sceneText").inputValue();
  await leave();
  await page.locator("#sceneText").waitFor({ state: "hidden" });
  await page.waitForFunction(() =>
    !document.querySelector(".scene-text-left") && (window as any).textWatch.drawn());
  // The finished page has to stay in the frame that is shown, not only in this moment.
  const last = await page.evaluate(() => (window as any).textWatch.frames as number);
  await page.waitForFunction(last => (window as any).textWatch.frames > last, last);
  const seen = await page.evaluate(() => {
    const { frames, looks, gone, copies, states } = Object.assign((window as any).textWatch, { on: false });
    return { frames, looks, gone, copies, states };
  });
  assert.ok(seen.frames > 1);
  assert.equal(seen.gone, 0, `the text was gone in ${seen.gone} of ${seen.looks} looks: ${seen.states}`);
  assert.deepEqual(seen.states, ["field", "copy", "page"], "each step from the field to the page was seen");
  assert.deepEqual(seen.copies, [text], "one copy stood in for the text");
}

/** A tap of one finger in the middle of `box`, as a phone sends them. */
export async function tap(page: Page, box: string) {
  await page.locator(box).evaluate(el => {
    const on = el.getBoundingClientRect();
    const canvas = document.querySelector("#engineCanvas")!;
    for (const type of ["pointerdown", "pointerup"]) {
      canvas.dispatchEvent(new PointerEvent(type, {
        bubbles: true, cancelable: true, pointerId: 5, pointerType: "touch", isPrimary: true, button: 0,
        clientX: on.x + on.width / 2, clientY: on.y + on.height / 2,
      }));
    }
  });
}

/** Type 1 to 5 where `focus` is. The shell opens apps with these keys on the launcher;
 * over an open document they must leave it alone. */
export async function digitsKeepTheFile(page: Page, focus: string, name: string, editor: string) {
  await page.locator(focus).first().focus();
  for (const digit of ["1", "2", "3", "4", "5"]) {
    await page.keyboard.press(digit);
    // Two frames: the shell has acted on the key and drawn the result.
    await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
    const shown = await page.evaluate(() => document.querySelector("#docFilename bdi")?.textContent?.trim());
    assert.equal(shown, name, `typing ${digit} in ${focus} left the open file`);
    assert.equal(await page.locator(editor).count(), 1, `typing ${digit} in ${focus} replaced the document`);
  }
}

/** Give the selected item long names and see each cut at its end in `row` of the list, in
 * both languages of the interface, with the whole name for a pointer and a screen reader. */
export async function longNamesKeepTheirStart(page: Page, row: string) {
  for (const [name, dir] of [
    ["Review the new request with Vendor services before the scope, fee and timeline are agreed", "ltr"],
    ["مراجعة الطلب الجديد مع خدمات الموردين قبل الاتفاق على النطاق والرسوم والجدول الزمني كاملا", "rtl"],
  ] as const) {
    await typeOver(page, name);
    await page.keyboard.press("Escape");
    const item = page.locator(row).first();
    await item.getByText(name, { exact: true }).waitFor();
    for (let round = 0; round < 2; round += 1) {
      const lang = await page.evaluate(() => document.documentElement.lang);
      const seen = await item.locator("bdi").evaluate(el => {
        const first = document.createRange();
        first.setStart(el.firstChild!, 0);
        first.setEnd(el.firstChild!, 1);
        const at = first.getBoundingClientRect();
        const box = el.getBoundingClientRect();
        const button = el.closest("button")!.getBoundingClientRect();
        const style = getComputedStyle(el);
        return {
          cut: el.scrollWidth > el.clientWidth,
          end: style.textOverflow,
          dir: style.direction,
          start: at.left >= Math.max(box.left, button.left) - 1 && at.right <= Math.min(box.right, button.right) + 1,
          hover: el.getAttribute("title"),
        };
      });
      assert.deepEqual(seen, { cut: true, end: "ellipsis", dir, start: true, hover: name }, `${dir} name, ${lang} interface`);
      assert.ok(await page.getByRole("button", { name, exact: true }).first().isVisible());
      await page.locator("#langToggle").click();
      await page.waitForFunction(was => document.documentElement.lang !== was, lang);
    }
  }
}

/** The long name of the open file keeps its beginning in the top bar, and `extension` too,
 * in both languages of the interface. */
export async function titleKeepsItsStart(page: Page, name: string, extension: string) {
  for (let round = 0; round < 2; round += 1) {
    const lang = await page.evaluate(() => document.documentElement.lang);
    const seen = await page.locator("#docFilename bdi").evaluate((el, ext) => {
      const [stem, end] = [...el.children] as HTMLElement[];
      const title = document.querySelector("#tbDocTitle")!.getBoundingClientRect();
      const inside = (part: { getBoundingClientRect(): DOMRect }) => {
        const at = part.getBoundingClientRect();
        return at.width > 0 && at.left >= title.left - 1 && at.right <= title.right + 1;
      };
      const first = document.createRange();
      const letters = document.createTreeWalker(stem!, NodeFilter.SHOW_TEXT).nextNode()!;
      first.setStart(letters, 0);
      first.setEnd(letters, 1);
      return {
        name: el.textContent,
        cut: stem!.scrollWidth > stem!.clientWidth,
        dots: getComputedStyle(stem!).textOverflow,
        start: inside(first),
        extension: end!.textContent,
        end: ext === "" || inside(end!),
      };
    }, extension);
    assert.deepEqual(seen, { name, cut: true, dots: "ellipsis", start: true, extension, end: true }, lang + " interface");
    await page.locator("#langToggle").click();
    await page.waitForFunction(was => document.documentElement.lang !== was, lang);
  }
}

/**
 * Type in the selected shape and close at once: the question comes every time. Discard
 * closes and drops the text, Stay keeps it, and once it is saved nothing is asked.
 * `load` opens the given file, or the original one, and selects the same shape.
 */
export async function closingAsksAboutTypedText(page: Page, load: (file?: Buffer) => Promise<void>) {
  const dialog = page.getByRole("alertdialog", { name: /unsaved edits/i });
  const text = page.locator("#sceneText");
  const typeAndClose = async (words: string) => {
    await openText(page);
    await page.keyboard.type(words);
    await page.locator("#btnCloseDoc").click();
    await dialog.waitFor({ timeout: 2_000 });
  };
  const closed = () => page.locator("#btnOpenTop:focus").waitFor();
  const shown = async () => {
    await openText(page);
    const now = await text.inputValue();
    await page.keyboard.press("Escape");
    await text.waitFor({ state: "hidden" });
    return now;
  };
  const before = await shown();

  await typeAndClose(" gone");
  await dialog.getByText("Discard edits", { exact: true }).click();
  await closed();
  await load();
  assert.equal(await shown(), before, "discarded text is gone");

  await typeAndClose(" kept");
  await dialog.getByRole("button", { name: "Stay on current file", exact: true }).click();
  await dialog.waitFor({ state: "hidden" });
  assert.equal(await shown(), before + " kept");

  await typeAndClose(" too");
  await dialog.getByRole("button", { name: "Stay on current file", exact: true }).click();
  await dialog.waitFor({ state: "hidden" });
  const saved = await saveAndClose(page, () => page.locator("#btnSaveTop").click());
  await load(saved);
  assert.equal(await shown(), before + " kept too", "the saved file has all that was typed");
}

/** Wait until nothing is unsaved. If that never comes, say what still is. */
async function allSaved(page: Page) {
  await page.locator("#modeChip:not(.dirty)").waitFor({ state: "attached" }).catch(async err => {
    const state = await page.evaluate(() => {
      const data = (sel: string) => ({ ...document.querySelector<HTMLElement>(sel)?.dataset });
      return {
        unsaved: data("#modeChip").unsaved,
        engine: data("#enginePanel"),
        editor: { ...data("#rosoomEditor"), ...data("#shara2e7Editor") },
        field: document.querySelector<HTMLTextAreaElement>("#sceneText")?.value,
        focus: document.activeElement?.id,
      };
    });
    throw new Error("still marked unsaved after Save: " + JSON.stringify(state), { cause: err });
  });
}

/** Save with `press`, then close without being asked. Returns the saved file. */
async function saveAndClose(page: Page, press: () => Promise<unknown>): Promise<Buffer> {
  const [download] = await Promise.all([page.waitForEvent("download"), press()]);
  const chunks: Buffer[] = [];
  for await (const chunk of await download.createReadStream()) chunks.push(Buffer.from(chunk));
  await allSaved(page);
  await page.locator("#btnCloseDoc").click();
  await page.locator("#btnOpenTop:focus").waitFor();
  assert.equal(await page.getByRole("alertdialog").count(), 0, "a saved file is not asked about");
  return Buffer.concat(chunks);
}

/** Hold every message to the worker, in order, until the returned function sends them. */
export async function holdWorker(page: Page, from: "now" | "the picture" = "now"): Promise<() => Promise<number>> {
  await page.evaluate(from => {
    const post = Worker.prototype.postMessage;
    const held: Array<() => void> = [];
    let last: Worker | undefined;
    Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
      last = this;
      // What is asked comes after the envelope of 34 bytes: 6 is a part of a diagram, 40 and 3
      // or 4 a slide or another page. Small pictures of slides are for the list.
      const [asked, scene, ...more] = new Uint8Array((args[0] as { header?: ArrayBuffer }).header ?? []).subarray(34);
      const isPicture = asked === 6 || asked === 40 && (scene === 4 || scene === 3 && more[12] === 0);
      if (from === "the picture" && !held.length && !isPicture) return (post as (...a: unknown[]) => void).apply(this, args);
      held.push(() => (post as (...a: unknown[]) => void).apply(this, args));
    } as typeof post;
    (window as unknown as { __isHeld: () => boolean }).__isHeld = () => held.length > 0;
    // The page starts a worker again that says nothing for five seconds, and a busy machine
    // can take that long for what a test does meanwhile. The time counts from the release.
    const [later, stop] = [window.setTimeout, window.clearTimeout];
    const limits = new Map<number, () => number>();
    const started = new Map<number, number>();
    const state = window as unknown as { __limits: number };
    state.__limits = 0;
    window.setTimeout = ((run: TimerHandler, ms = 0, ...args: unknown[]) => {
      if (ms < 5_000) return later.call(window, run, ms, ...args);
      state.__limits += 1;
      limits.set(-state.__limits, () => later.call(window, run, ms, ...args));
      return -state.__limits;
    }) as typeof window.setTimeout;
    window.clearTimeout = id => {
      if (id !== undefined && limits.delete(id)) return;
      stop.call(window, started.get(id ?? 0) ?? id);
    };
    const go = () => {
      Worker.prototype.postMessage = post;
      window.setTimeout = later;
      limits.forEach((start, id) => started.set(id, start()));
      limits.clear();
    };
    // The worker breaks instead, with everything that was on its way to it.
    (window as unknown as { __break: () => number }).__break = () => {
      go();
      last?.dispatchEvent(new Event("error", { cancelable: true }));
      return held.length;
    };
    (window as unknown as { __release: () => number }).__release = () => {
      go();
      held.forEach(send => send());
      return held.length;
    };
  }, from);
  return () => page.evaluate(() => (window as unknown as { __release: () => number }).__release());
}

/**
 * After `holdWorker`: the worker breaks, and the one started in its place gets nothing yet, so
 * it is not ready. `go` lets it go on, `fail` breaks it too.
 */
export async function breakWorker(page: Page) {
  const lost = await page.evaluate(() => {
    const state = window as unknown as { __break: () => number; __go: () => void; __fail?: () => void };
    const lost = state.__break();
    const post = Worker.prototype.postMessage;
    const held: Array<() => void> = [];
    state.__fail = undefined;
    // In the same turn, so nothing gets to the new worker before.
    Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
      held.push(() => (post as (...a: unknown[]) => void).apply(this, args));
      state.__fail = () => {
        Worker.prototype.postMessage = post;
        this.dispatchEvent(new Event("error", { cancelable: true }));
      };
    } as typeof post;
    state.__go = () => {
      Worker.prototype.postMessage = post;
      held.forEach(send => send());
    };
    return lost;
  });
  assert.ok(lost > 0, "an edit was on its way");
  await page.locator("#engineRecover").waitFor();
  await page.locator("#engineRecover").scrollIntoViewIfNeeded();
  return {
    go: () => page.evaluate(() => (window as unknown as { __go: () => void }).__go()),
    fail: async () => {
      await page.waitForFunction(() => (window as unknown as { __fail?: () => void }).__fail);
      await page.evaluate(() => (window as unknown as { __fail: () => void }).__fail());
    },
  };
}

/**
 * Where "Recover edits" and "Discard pending edits" are laid out, and the bar on the screen. A
 * button is drawn a little smaller while it is pressed, which does not change its place. A box
 * that scrolls does move what is in it.
 */
export function recoveryButtons(page: Page) {
  return page.evaluate(() => {
    const bar = document.querySelector(".engine-bar")!;
    const { x, y } = bar.getBoundingClientRect();
    const place = (id: string) => {
      const el = document.getElementById(id)!;
      if (el.hidden) return null;
      let [left, top] = [el.offsetLeft, el.offsetTop];
      for (let box = el.parentElement!; ; box = box.parentElement!) {
        left -= box.scrollLeft;
        top -= box.scrollTop;
        if (box === bar) return [left, top, el.offsetWidth, el.offsetHeight];
      }
    };
    return { bar: [x, y], recover: place("engineRecover"), discard: place("engineDiscard") };
  });
}

/** How far the bar and the boxes in it are scrolled, for the message of a failed test. */
const barScroll = (page: Page) => page.evaluate(() => document.documentElement.lang + ": "
  + [".engine-bar", ".engine-actions", ".engine-texts"].map(name => {
    const { scrollLeft, scrollWidth, clientWidth } = document.querySelector(name)!;
    return `${name} scrollLeft ${scrollLeft}, scrollWidth ${scrollWidth}, clientWidth ${clientWidth}`;
  }).join("; "));

/**
 * Press "Recover edits" while the new worker starts, and let it get ready in the middle of the
 * press. Neither button may move, also when everything in the bar was scrolled to its end and
 * the texts get shorter. `text` is what the bar says by then.
 */
export async function pressRecoverWhileItGetsReady(page: Page, go: () => Promise<unknown>, text: string) {
  await page.evaluate(() => {
    const end = document.documentElement.dir === "rtl" ? -10_000 : 10_000;
    for (const name of [".engine-bar", ".engine-actions", ".engine-texts"]) document.querySelector(name)!.scrollLeft = end;
  });
  for (const id of ["engineDiscard", "engineRecover"]) {
    const box = (await page.locator("#" + id).boundingBox())!;
    assert.ok(box.x >= 0 && box.x + box.width <= page.viewportSize()!.width, id + " clipped");
  }
  const where = await recoveryButtons(page);
  const scrolled = await barScroll(page);
  assert.ok(where.recover && where.discard, "both buttons are there");
  const { x, y, width, height } = (await page.locator("#engineRecover").boundingBox())!;
  await page.mouse.move(x + width / 2, y + height / 2);
  await page.mouse.down();
  await go();
  await page.locator('#enginePanel[data-engine-status="ready"]').waitFor();
  await page.locator(".engine-bar").getByText(text, { exact: true }).waitFor();
  const now = await recoveryButtons(page);
  assert.deepEqual(now, where, `a button moved at ${page.viewportSize()?.width}: ${JSON.stringify(where)}, then `
    + `${JSON.stringify(now)}\nbefore: ${scrolled}\nafter: ${await barScroll(page)}`);
  assert.equal(await page.locator("#enginePanel").getAttribute("data-engine-drafts"), "true", "nothing is recovered yet");
  await page.mouse.up();
}

/**
 * The document gives a list other marks than were typed: it numbers the rows anew and
 * takes what is left of a bullet away. The caret and what is selected stay with their
 * letters, also when more was typed or a word was composed before the document answered,
 * and the saved file has all of it. `open` shows a file with one label, given as HTML,
 * and `save` finishes the text and returns the file with its markup readable.
 */
export async function theCaretStaysInAList(
  page: Page,
  open: (html: string | Buffer) => Promise<void>,
  save: () => Promise<{ file: Buffer; markup: string }>,
  [one, two, three, four]: readonly [string, string, string, string],
  [before, after, composed]: readonly [string, string, string],
) {
  const field = page.locator("#sceneText");
  const engine = page.locator("#enginePanel");
  const list = (kind: "ul" | "ol") =>
    `<${kind}>${[one, two, three, four].map(row => `<li>${row}</li>`).join("")}</${kind}>`;
  /** `|` is the caret, and two of them are the ends of what is selected. */
  const read = (marked: string) => {
    const parts = marked.split("|");
    const start = parts[0]!.length;
    return { text: parts.join(""), start, end: parts.length > 2 ? start + parts[1]!.length : start };
  };
  const now = () => field.evaluate(el => {
    const { value, selectionStart, selectionEnd } = el as HTMLTextAreaElement;
    return { text: value, start: selectionStart, end: selectionEnd };
  });
  const put = async (marked: string) => {
    const want = read(marked);
    assert.equal(await field.inputValue(), want.text);
    await field.evaluate((el, [start, end]) => (el as HTMLTextAreaElement).setSelectionRange(start!, end!), [want.start, want.end]);
  };
  const shows = async (marked: string, what: string) => {
    const want = read(marked);
    await page.waitForFunction(
      text => document.querySelector<HTMLTextAreaElement>("#sceneText")?.value === text, want.text,
    ).catch(async err => {
      throw new Error(`${what}: ${JSON.stringify(await now())} instead of ${JSON.stringify(want)}`, { cause: err });
    });
    assert.deepEqual(await now(), want, what);
  };
  const edit = async (html: string) => {
    await open(html);
    await openText(page);
  };
  /** The saved file has these rows, and shows `text` when it is opened again. */
  const saved = async (text: string, rows: string[], loose: string[] = []) => {
    const { file, markup } = await save();
    for (const row of rows) assert.ok(markup.includes(`<li>${row}</li>`), `${row} is no row of the list in ${markup}`);
    assert.equal(markup.split("<li>").length - 1, rows.length, markup);
    for (const row of loose) assert.ok(markup.includes(row) && !markup.includes(`<li>${row}`), `${row} in ${markup}`);
    assert.doesNotMatch(markup, /•/, "no bullet is left as a letter");
    await open(file);
    assert.equal(await (await openText(page)).inputValue(), text);
    await page.keyboard.press("Escape");
  };

  // Backspace before a word takes the space of its bullet, and the document the bullet.
  await edit(list("ul"));
  await put(`• ${one}\n• |${two}\n• ${three}\n• ${four}`);
  await page.keyboard.press("Backspace");
  await shows(`• ${one}\n|${two}\n• ${three}\n• ${four}`, "the bullet is gone");
  await page.keyboard.type(before + "xy");
  await shows(`• ${one}\n${before}xy|${two}\n• ${three}\n• ${four}`, "typing goes on there");
  await page.keyboard.press("Backspace");
  await page.keyboard.press("Backspace");
  await shows(`• ${one}\n${before}|${two}\n• ${three}\n• ${four}`, "Backspace takes letters there");
  await saved(`• ${one}\n${before}${two}\n• ${three}\n• ${four}`, [one, three, four], [before + two]);

  // A row in the middle is deleted: the ones after it get other numbers.
  const old = `1. ${one}\n|2. ${two}\n|3. ${three}\n4. ${four}`;
  await edit(list("ol"));
  await put(old);
  await page.keyboard.press("Delete");
  await shows(`1. ${one}\n|2. ${three}\n3. ${four}`, "the numbers follow");
  await page.keyboard.press("End");
  await page.keyboard.type(after);
  await shows(`1. ${one}\n2. ${three}${after}|\n3. ${four}`, "typing goes on there");
  await saved(`1. ${one}\n2. ${three}${after}\n3. ${four}`, [one, three + after, four]);

  // The document answers late: more was typed by then, and is selected.
  await edit(list("ol"));
  await put(old);
  let release = await holdWorker(page);
  await page.keyboard.press("Delete");
  await page.keyboard.press("End");
  await page.keyboard.type(after);
  await page.keyboard.press("Shift+Home");
  await shows(`1. ${one}\n|3. ${three}${after}|\n4. ${four}`, "before the answer");
  assert.ok((await release()) > 0, "the deletion was held back");
  await shows(`1. ${one}\n|2. ${three}${after}|\n3. ${four}`, "what is selected stays selected");
  await page.keyboard.press("End");
  await page.keyboard.type(after);
  await shows(`1. ${one}\n2. ${three}${after}${after}|\n3. ${four}`, "typing goes on after it");
  await saved(`1. ${one}\n2. ${three}${after}${after}\n3. ${four}`, [one, three + after + after, four]);

  // The text was left before the answer.
  await edit(list("ol"));
  await put(old);
  release = await holdWorker(page);
  await page.keyboard.press("Delete");
  await page.keyboard.press("End");
  await page.keyboard.type(after);
  await page.keyboard.press("Enter");
  await field.waitFor({ state: "hidden" });
  assert.ok((await release()) > 0, "the deletion was held back");
  await saved(`1. ${one}\n2. ${three}${after}\n3. ${four}`, [one, three + after, four]);

  // A word is being composed: the field is left to the input method until it is done.
  await edit(list("ol"));
  await put(old);
  release = await holdWorker(page);
  await page.keyboard.press("Delete");
  await page.keyboard.press("End");
  const compose = (kind: string, word: string, was: string) => field.evaluate((el, [kind, word, was]) => {
    const area = el as HTMLTextAreaElement;
    const end = area.selectionEnd;
    area.setRangeText(word!, end - was!.length, end, "end");
    area.dispatchEvent(kind === "input"
      ? new InputEvent("input", { bubbles: true, isComposing: true })
      : new CompositionEvent(kind!, { bubbles: true, data: word! }));
  }, [kind, word, was] as const);
  await compose("compositionstart", "", "");
  await compose("input", composed.slice(0, 1), "");
  const rev = Number(await engine.getAttribute("data-engine-rev"));
  assert.ok((await release()) > 0, "the deletion was held back");
  await page.waitForFunction(
    rev => Number(document.querySelector<HTMLElement>("#enginePanel")?.dataset.engineRev) > rev, rev);
  await page.waitForTimeout(300);
  await shows(`1. ${one}\n3. ${three}${composed.slice(0, 1)}|\n4. ${four}`, "the shell leaves the word alone");
  await compose("input", composed, composed.slice(0, 1));
  await compose("compositionend", composed, composed);
  await shows(`1. ${one}\n2. ${three}${composed}|\n3. ${four}`, "the word is done");
  await page.keyboard.type(after);
  await shows(`1. ${one}\n2. ${three}${composed}${after}|\n3. ${four}`, "typing goes on after the word");
  await saved(`1. ${one}\n2. ${three}${composed}${after}\n3. ${four}`, [one, three + composed + after, four]);
}

/**
 * Close is pressed while the typed text is still on its way to a slow worker, then Stay
 * and Save. With `early`, Save too is pressed before the worker has the text. The file
 * has all of it, and nothing stays marked as unsaved.
 */
export async function slowTextIsSavedAfterStay(page: Page, load: (file?: Buffer) => Promise<void>, early: boolean) {
  const words = " on its way";
  const dialog = page.getByRole("alertdialog", { name: /unsaved edits/i });
  await openText(page);
  const before = await page.locator("#sceneText").inputValue();
  await page.locator('.scene-text[style*="opacity: 1"]').waitFor();
  const rev = await page.locator("#enginePanel").getAttribute("data-engine-rev");
  const release = await holdWorker(page);
  await page.keyboard.type(words);
  await page.locator("#btnCloseDoc").click();
  await dialog.waitFor({ timeout: 2_000 });
  assert.equal(await page.locator("#enginePanel").getAttribute("data-engine-rev"), rev, "the text is still on its way");
  await dialog.getByRole("button", { name: "Stay on current file", exact: true }).click();
  await dialog.waitFor({ state: "hidden" });
  const save = () => page.locator("#btnSaveTop").click();
  const send = async () => assert.ok((await release()) > 0, "the text was held back");
  if (!early) await send();
  const file = await saveAndClose(page, async () => {
    await save();
    if (early) await send();
  });
  await load(file);
  await openText(page);
  assert.equal(await page.locator("#sceneText").inputValue(), before + words, "the file has the late text");
}

/**
 * The worker breaks before the typed text is confirmed. The file is marked unsaved all the
 * time, the text is sent again to the new worker, and the saved file has it.
 */
export async function typedTextOutlivesAFault(page: Page, load: (file?: Buffer) => Promise<void>, list: string) {
  const words = " after the fault";
  const log: string[] = [];
  page.on("console", msg => log.push(msg.text()));
  await openText(page);
  const before = await page.locator("#sceneText").inputValue();
  await page.locator('.scene-text[style*="opacity: 1"]').waitFor();
  await holdWorker(page);
  await page.keyboard.type(words);
  await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
  const lost = await page.evaluate(() => (window as unknown as { __break: () => number }).__break());
  assert.ok(lost > 0, "the text was on its way");
  assert.equal(await page.locator("#modeChip.dirty").count(), 1, "still not saved");
  await page.locator(list).first().getByText(words.trim()).waitFor().catch(async (error: Error) => {
    // Why it did not come back: what the engine, the list and the log say.
    const seen = await page.evaluate(list => ({
      engine: { ...document.querySelector<HTMLElement>("#enginePanel")?.dataset },
      deck: { ...document.querySelector<HTMLElement>("#shara2e7Editor")?.dataset },
      field: document.querySelector<HTMLTextAreaElement>("#sceneText")?.value,
      list: [...document.querySelectorAll(list)].map(el => el.textContent),
    }), list);
    throw new Error(`${error.message}\n${JSON.stringify(seen)}\n${log.slice(-60).join("\n")}`);
  });
  assert.equal(await page.locator("#sceneText").inputValue(), before + words);
  await load(await saveAndClose(page, () => page.locator("#btnSaveTop").click()));
  await openText(page);
  assert.equal(await page.locator("#sceneText").inputValue(), before + words, "the file has it");
}

/**
 * A word is still being composed in the first entry of `list` when the second one is
 * pressed on the page. The input method finishes it before the field has lost the focus,
 * right after, or later. The word belongs to the first text and the second stays the same.
 */
export async function aWordFinishedLateStaysInItsText(page: Page, list: string, box: string) {
  const entry = (i: number) => page.locator(list).nth(i);
  const canvas = () => wholePage(page);
  const chosen = (i: number) => page.waitForFunction(
    ([sel, at]) => document.querySelectorAll(sel as string)[at as number]?.getAttribute("aria-pressed") === "true",
    [list, i] as const,
  );
  await entry(1).click();
  await chosen(1);
  await page.locator(box).waitFor();
  const from = await canvas();
  const on = (await page.locator(box).boundingBox())!;
  const [dx, dy] = [on.x + on.width / 2 - from.x, on.y + on.height / 2 - from.y];
  const other = await (await openText(page)).inputValue();
  await page.keyboard.press("Escape");

  for (const [when, word] of [["before", "مرحبا"], ["after", "ルート"], ["later", "سلام"]] as const) {
    await entry(0).click();
    await chosen(0);
    const text = await openText(page);
    await text.evaluate((el, [when, word]) => {
      const area = el as HTMLTextAreaElement;
      const end = () => area.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: word }));
      if (when === "later") area.addEventListener("blur", () => setTimeout(end, 0), { once: true });
      else area.addEventListener("blur", end, { once: true, capture: when === "before" });
      area.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true, data: "" }));
      area.value = word!;
      area.dispatchEvent(new InputEvent("input", { bubbles: true, isComposing: true }));
    }, [when, word] as const);
    const at = await canvas();
    await page.mouse.click(at.x + dx, at.y + dy);
    await chosen(1);
    await entry(0).getByText(word, { exact: true }).waitFor();
    // What the second text holds here and in the document.
    assert.equal(await (await openText(page)).inputValue(), other, `finished ${when} the blur`);
    await page.keyboard.press("Escape");
    await page.locator("#sceneText").waitFor({ state: "hidden" });
    assert.equal(await entry(1).locator("bdi").textContent(), other, `finished ${when} the blur`);
  }
}

/**
 * The document refuses the text of the first entry of `list` while the caret is in the
 * second. The caret leaves, by a press on the third or by Escape, and the refused text is
 * shown again. What is pressed next was meant for something else: it changes, moves and
 * removes nothing. Only going into the text does. `tooMuch` is a text the document
 * refuses, beginning with the given line; `at` are the attributes of `box` with the place
 * of the selected item, `remove` is the button that deletes it, and `others` are more
 * buttons for the selected item.
 */
export async function keysLeaveAReturnedTextAlone(
  page: Page,
  { list, box, at, remove, others = [], tooMuch }: {
    list: string; box: string; at: [string, string]; remove: string; others?: string[]; tooMuch: (first: string) => string;
  },
) {
  const entry = (i: number) => page.locator(list).nth(i);
  const text = page.locator("#sceneText");
  const names = () => page.locator(list + " bdi").allTextContents();
  const chosen = (i: number) => page.waitForFunction(
    ([sel, at]) => document.querySelectorAll(sel as string)[at as number]?.getAttribute("aria-pressed") === "true",
    [list, i] as const,
  );
  const choose = async (i: number) => {
    await entry(i).click();
    await chosen(i);
    await page.locator(box).waitFor();
  };
  const place = async () => [await num(page, box, at[0]), await num(page, box, at[1])];
  const frames = () => page.evaluate(() =>
    new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
  await choose(2);
  const from = await wholePage(page);
  const on = (await page.locator(box).boundingBox())!;
  const third = [on.x + on.width / 2 - from.x, on.y + on.height / 2 - from.y] as const;

  for (const leave of ["press", "Escape"] as const) {
    await choose(0);
    const spot = await place();
    const first = "refused after " + leave;
    const long = tooMuch(first);
    await openText(page);
    const release = await holdWorker(page);
    await text.fill(long);
    await choose(1);
    await openText(page);
    await page.keyboard.type("b");
    const typed = await text.inputValue();
    await release();
    // It is said which text was refused: the caret is in another one.
    await page.getByText(new RegExp(`${first}.*could not take this text.*shown again`)).first().waitFor({ state: "attached" });
    await page.locator("#sceneText:focus").waitFor();
    assert.equal(await text.inputValue(), typed, "the caret stays where it is");
    await page.waitForFunction(
      ([sel, want]) => document.querySelectorAll(sel + " bdi")[1]?.textContent === want, [list, typed] as const);
    const before = await names();

    if (leave === "press") {
      const canvas = await wholePage(page);
      await page.mouse.click(canvas.x + third[0], canvas.y + third[1]);
    } else {
      await page.keyboard.press("Escape");
    }
    await chosen(0);
    await text.waitFor();
    assert.equal(await text.inputValue(), long);
    await page.locator("#pdfViewport:focus").waitFor();
    const same = async (after: string) => {
      await frames();
      await chosen(0);
      assert.equal(await text.inputValue(), long, `${after} changed the text (${leave})`);
      assert.deepEqual(await place(), spot, `${after} moved it (${leave})`);
      assert.deepEqual(await names(), before, `${after} changed the document (${leave})`);
      assert.equal(await page.locator("#sceneText:focus").count(), 0, `${after} went into the text (${leave})`);
    };
    await page.keyboard.type("hello");
    await same("typing");
    for (const key of ["ArrowRight", "ArrowDown", "Shift+ArrowLeft", "Delete", "Backspace", "Enter"]) {
      await page.keyboard.press(key);
      await same(key);
    }
    await page.locator(remove).click();
    await same("the button that deletes");
    for (const button of others) {
      await page.locator(button).click();
      await same(button);
    }
    // The document refused this text, so it stays in sight, whatever is pressed.
    const page1 = await wholePage(page);
    await page.mouse.click(page1.x + page1.width - 8, page1.y + page1.height - 8);
    await same("a press on the empty page");
    await page.keyboard.type("x");
    await same("a letter after it");

    // F2 goes into it, with the caret at its end and nothing selected.
    await openText(page);
    const caret = await text.evaluate(el => {
      const area = el as HTMLTextAreaElement;
      return [area.selectionStart, area.selectionEnd, area.value.length];
    });
    assert.deepEqual(caret, [long.length, long.length, long.length]);
    await text.fill("short " + leave);
    await entry(0).getByText("short " + leave, { exact: true }).waitFor();
    await page.keyboard.press("Escape");
    await text.waitFor({ state: "hidden" });
    // Chosen by the user, the item takes the keys again.
    await choose(0);
    await page.locator("#pdfViewport").focus();
    await page.keyboard.press("ArrowRight");
    await page.waitForFunction(
      ([sel, name, was]) => Number(document.querySelector(sel as string)?.getAttribute(name as string)) > (was as number),
      [box, at[0], spot[0]!] as const);
    assert.deepEqual((await names()).slice(1), before.slice(1));
  }
}

/** Where a point of the selection `box` is on the screen, also when the box is turned: at
 * `x` and `y` of its width and height, moved by CSS pixels along its own axes. */
async function pointOf(page: Page, box: string, angle: string, [x, y]: Spot, [dx, dy]: Spot = [0, 0]) {
  await wholePage(page);
  return page.locator(box).evaluate((el, [attr, x, y, dx, dy]) => {
    const at = el.getBoundingClientRect();
    const { offsetWidth: w, offsetHeight: h } = el as HTMLElement;
    const turn = Number(el.getAttribute(attr as string)) * Math.PI / 180;
    const [px, py] = [((x as number) - 0.5) * w + (dx as number), ((y as number) - 0.5) * h + (dy as number)];
    return [
      at.x + at.width / 2 + px * Math.cos(turn) - py * Math.sin(turn),
      at.y + at.height / 2 + px * Math.sin(turn) + py * Math.cos(turn),
    ] as [number, number];
  }, [angle, x, y, dx, dy] as const);
}

type Spot = readonly [number, number];
/** An edge of the selection: a place on it, and the way out of the shape. */
const EDGES: Array<[string, Spot, Spot]> = [
  ["top", [0.3, 0], [0, -1]],
  ["bottom", [0.3, 1], [0, 1]],
  ["left", [0, 0.25], [-1, 0]],
  ["right", [1, 0.25], [1, 0]],
];

const cursorAt = (page: Page, at: Spot) => page.evaluate(
  ([x, y]) => getComputedStyle(document.elementFromPoint(x!, y!)!).cursor, at as [number, number]);

/** Press at a point with one finger and let go, `by` pixels further in both directions. */
export async function finger(page: Page, at: Spot, by = 0) {
  await page.evaluate(([x, y, by]) => {
    const on = document.elementFromPoint(x!, y!)!;
    const steps: Array<[string, number]> = by
      ? [["pointerdown", 0], ["pointermove", by / 2], ["pointermove", by], ["pointerup", by]]
      : [["pointerdown", 0], ["pointerup", 0]];
    for (const [type, by] of steps) {
      on.dispatchEvent(new PointerEvent(type, {
        bubbles: true, cancelable: true, pointerId: 7, pointerType: "touch", isPrimary: true, button: 0,
        clientX: x! + by, clientY: y! + by,
      }));
    }
  }, [at[0], at[1], by]);
}

const twoFrames = (page: Page) => page.evaluate(() =>
  new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));

async function dragFrom(page: Page, [x, y]: Spot, dx: number, dy: number, held?: () => Promise<unknown>) {
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + dx, y + dy, { steps: 5 });
  await held?.();
  await page.mouse.up();
}

export type SceneUnderTest = {
  /** The entries of the list of shapes, the selection box, and what its attributes begin with. */
  list: string;
  box: string;
  at: string;
  /** The handles are named after it, and so is the Undo button. */
  app: "rosoom" | "shara2e7";
};

function hands(page: Page, { list, box, at, app }: SceneUnderTest) {
  const text = page.locator("#sceneText");
  const entry = (i: number) => page.locator(list).nth(i);
  const angle = at + "angle";
  const place = () => Promise.all(["x", "y", "w", "h", "angle"].map(name => num(page, box, at + name)));
  return {
    text, entry, angle, place,
    async choose(i: number) {
      await entry(i).click();
      await page.waitForFunction(
        ([sel, i]) => document.querySelectorAll(sel as string)[i as number]?.getAttribute("aria-pressed") === "true",
        [list, i] as const);
      await page.locator(box).waitFor();
    },
    async open() {
      await openText(page);
      await page.locator('.scene-text[style*="opacity: 1"]').waitFor();
    },
    name: (i: number, want: string) => page.waitForFunction(
      ([sel, i, want]) => document.querySelectorAll(sel + " bdi")[i as number]?.textContent === want,
      [list, i, want] as const),
    async back(want: number[]) {
      await page.locator(`#${app}Undo:enabled`).click();
      for (const [i, name] of ["x", "y", "w", "h", "angle"].entries()) {
        await waitNum(page, box, at + name, want[i]!, 1);
      }
    },
    async moved(was: number[], how: string) {
      const now = await place();
      assert.ok(Math.abs(now[0]! - was[0]!) > 10 && Math.abs(now[1]! - was[1]!) > 10, `${how} moves it: ${was} to ${now}`);
      assert.deepEqual(now.slice(2), was.slice(2), `${how} only moves it`);
    },
  };
}

/**
 * While the text of a shape is open its frame stays a frame: the edges move the shape, the
 * handles resize and turn it, and inside the text is selected. What was typed is kept and
 * is the step before the move. In both languages of the interface.
 */
export async function theFrameMovesTheShapeWhileTyping(page: Page, scene: SceneUnderTest) {
  const { text, entry, angle, place, choose, open, name, back, moved } = hands(page, scene);
  const { box, app } = scene;
  await choose(0);
  const old = (await entry(0).locator("bdi").textContent())!;
  const start = await place();
  for (let round = 0; round < 2; round += 1) {
    const lang = await page.evaluate(() => document.documentElement.lang);
    for (const [i, [side, on, out]] of EDGES.entries()) {
      await open();
      await page.keyboard.type("+");
      // One pixel inside of the edge, and five outside.
      const off = i % 2 ? 5 : -1;
      const from = await pointOf(page, box, angle, on, [out[0] * off, out[1] * off]);
      assert.equal(await cursorAt(page, from), "move", `${side} edge, ${lang}`);
      const inside = await pointOf(page, box, angle, [0.3, 0.5]);
      assert.equal(await cursorAt(page, inside), "text", `inside, ${lang}`);
      await dragFrom(page, from, 40, 30);
      await text.waitFor({ state: "hidden" });
      await moved(start, `the ${side} edge, ${lang}`);
      await page.locator("#pdfViewport:focus").waitFor();
      await name(0, old + "+");
      // First the move is taken back, then the text.
      await back(start);
      await name(0, old + "+");
      await page.locator(`#${app}Undo:enabled`).click();
      await name(0, old);
    }

    // A corner resizes it, the round handle turns it, and the turned frame moves it.
    await open();
    await page.keyboard.type("+");
    await dragBy(page, `#${app}ResizeHandle`, 40, 30);
    await text.waitFor({ state: "hidden" });
    const larger = await place();
    assert.ok(larger[2]! > start[2]! + 10 && larger[3]! > start[3]! + 10, `resized from ${start} to ${larger}`);
    await name(0, old + "+");
    await back(start);
    await page.locator(`#${app}Undo:enabled`).click();
    await name(0, old);
    await open();
    await page.keyboard.type("+");
    await dragBy(page, `#${app}RotateHandle`, 60, 30);
    await text.waitFor({ state: "hidden" });
    const turned = await place();
    assert.ok(turned[4]! > 10, `turned to ${turned[4]}`);
    await name(0, old + "+");
    await open();
    const top = await pointOf(page, box, angle, [0.3, 0], [0, 1]);
    assert.equal(await cursorAt(page, top), "move", "turned");
    await dragFrom(page, top, 40, 30);
    await moved(turned, "the edge of the turned shape");
    await back(turned);
    await back(start);
    await name(0, old + "+");
    await page.locator(`#${app}Undo:enabled`).click();
    await name(0, old);

    // Dragging inside selects letters.
    await open();
    await text.fill("words to be selected");
    const line = (await text.boundingBox())!;
    const y = line.y + Math.min(line.height, 20) / 2;
    await dragFrom(page, [line.x + line.width * 0.3, y], line.width * 0.4, 0);
    const [from, to] = await text.evaluate(el => {
      const area = el as HTMLTextAreaElement;
      return [area.selectionStart, area.selectionEnd];
    });
    assert.ok(from! < to!, "letters are selected");
    assert.deepEqual(await place(), start);
    await page.locator("#sceneText:focus").waitFor();

    // A click on the edge leaves the text. Then the arrows move the shape, and a letter
    // starts its text anew.
    const edge = await pointOf(page, box, angle, [0.3, 0], [0, 1]);
    await page.mouse.click(edge[0], edge[1]);
    await text.waitFor({ state: "hidden" });
    await page.locator("#pdfViewport:focus").waitFor();
    assert.deepEqual(await place(), start);
    await page.keyboard.press("ArrowRight");
    await page.waitForFunction(
      ([sel, attr, was]) => Number(document.querySelector(sel as string)?.getAttribute(attr as string)) > (was as number),
      [box, scene.at + "x", start[0]!] as const);
    await back(start);
    await page.locator("#pdfViewport").focus();
    await page.keyboard.type("new");
    assert.equal(await text.inputValue(), "new");
    await page.keyboard.press("Escape");
    await name(0, "new");
    await page.locator(`#${app}Undo:enabled`).click();
    await name(0, "words to be selected");
    await page.locator(`#${app}Undo:enabled`).click();
    await name(0, old);

    await page.locator("#langToggle").click();
    await page.waitForFunction(was => document.documentElement.lang !== was, lang);
  }
}

/**
 * The frame of a text with a finger, with a word still being composed, with a slow worker
 * and on a shape one line high. `bare` is the entry of a text without a fill: one press
 * selects it and drags it away.
 */
export async function theFrameLosesNoLetter(page: Page, scene: SceneUnderTest, bare: number) {
  const { text, entry, angle, place, choose, open, name, back, moved } = hands(page, scene);
  const { box, app } = scene;

  // Selected and dragged in one press.
  await choose(bare);
  const middle = await pointOf(page, box, angle, [0.5, 0.5]);
  const lying = await place();
  await choose(0);
  await dragFrom(page, middle, 40, 30);
  await page.waitForFunction(
    ([sel, i]) => document.querySelectorAll(sel as string)[i as number]?.getAttribute("aria-pressed") === "true",
    [scene.list, bare] as const);
  await moved(lying, "one press");
  await back(lying);

  await choose(0);
  const start = await place();
  const old = (await entry(0).locator("bdi").textContent())!;

  // A finger, a little outside of the edge. The text does not open again.
  await open();
  await page.keyboard.type("1");
  await finger(page, await pointOf(page, box, angle, [0.3, 0], [0, -4]), 40);
  await text.waitFor({ state: "hidden" });
  await moved(start, "a finger");
  await name(0, old + "1");
  await back(start);
  assert.ok(await text.isHidden());

  // The input method finishes the word only while the shape is already being dragged.
  await open();
  const compose = (type: string, value: string) => text.evaluate((el, [kind, now]) => {
    (el as HTMLTextAreaElement).value = now!;
    el.dispatchEvent(kind === "input"
      ? new InputEvent("input", { bubbles: true, isComposing: true })
      : new CompositionEvent(kind!, { bubbles: true, data: now }));
  }, [type, value]);
  await compose("compositionstart", "");
  await compose("input", "مرح");
  await dragFrom(page, await pointOf(page, box, angle, [0.3, 0], [0, 1]), 40, 30, () => compose("compositionend", "مرحبا"));
  await text.waitFor({ state: "hidden" });
  await name(0, "مرحبا");
  await moved(start, "a drag while a word is composed");
  await back(start);
  await name(0, "مرحبا");

  // The worker has seen none of it when the shape is dropped.
  await open();
  await page.keyboard.press("ControlOrMeta+End");
  const release = await holdWorker(page);
  await page.keyboard.type(" slow");
  await dragFrom(page, await pointOf(page, box, angle, [0.3, 0], [0, 1]), 40, 30);
  assert.ok((await release()) > 0, "the text was held back");
  await name(0, "مرحبا slow");
  await moved(start, "a drag with a slow worker");
  await back(start);
  await name(0, "مرحبا slow");

  // One line high: the text can still be pressed, and the edge still moves it.
  const high = await page.locator(box).evaluate(el => (el as HTMLElement).offsetHeight);
  await dragBy(page, `#${app}ResizeHandle-s`, 0, 24 - high, { keys: ["Alt"] });
  const low = await place();
  assert.ok(low[3]! < start[3]!, `one line high: ${low}`);
  await open();
  for (const dy of [-6, 0, 6]) {
    const at = await pointOf(page, box, angle, [0.3, 0.5], [0, dy]);
    assert.equal(await cursorAt(page, at), "text", `${dy} px from the middle of a line`);
    await page.mouse.click(at[0], at[1]);
    await page.locator("#sceneText:focus").waitFor();
  }
  const outside = await pointOf(page, box, angle, [0.3, 0], [0, -3]);
  assert.equal(await cursorAt(page, outside), "move");
  await dragFrom(page, outside, 40, 30);
  await text.waitFor({ state: "hidden" });
  await moved(low, "the edge of one line");
  await name(0, "مرحبا slow");
  // There is little room for a finger beside that edge: a tap on it opens the text too.
  assert.ok(await text.isHidden());
  await finger(page, await pointOf(page, box, angle, [0.3, 0], [0, -3]));
  await page.locator("#sceneText:focus").waitFor();
  assert.equal(await text.inputValue(), "مرحبا slow");
}

/** Three shapes at least, and what it takes to arrange them. `add` is the button for one more. */
async function layout(page: Page, scene: SceneUnderTest, add: string) {
  const { entry, choose } = hands(page, scene);
  const { list, box, app } = scene;
  while (await page.locator(list).count() < 3) {
    const n = await page.locator(list).count();
    await page.locator(add).click();
    await entry(n).waitFor();
  }
  const chosen = (i: number) => page.locator(box).and(page.locator(`[${scene.at}id]`)).waitFor().then(() =>
    page.waitForFunction(
      ([sel, i]) => document.querySelectorAll(sel as string)[i as number]?.getAttribute("aria-pressed") === "true",
      [list, i] as const));
  const width = (i: 0 | 1) => page.locator(box).evaluate(
    (el, i) => [(el as HTMLElement).offsetWidth, (el as HTMLElement).offsetHeight][i]!, i);
  /** The middle of the selected shape, from the corner of the page. */
  const middle = async (): Promise<Spot> => {
    const canvas = await wholePage(page);
    const at = (await page.locator(box).boundingBox())!;
    return [at.x + at.width / 2 - canvas.x, at.y + at.height / 2 - canvas.y];
  };
  const size = async (i: number, w: number, h: number) => {
    await choose(i);
    await dragBy(page, `#${app}ResizeHandle`, w - await width(0), h - await width(1), { keys: ["Alt"] });
    const now = [await width(0), await width(1)];
    assert.ok(Math.abs(now[0]! - w) <= 2 && Math.abs(now[1]! - h) <= 2, `${now} instead of ${w}, ${h}`);
  };
  const put = async (i: number, [x, y]: Spot) => {
    await choose(i);
    const from = await middle();
    if (Math.hypot(x - from[0], y - from[1]) > 4) {
      await dragBy(page, box, x - from[0], y - from[1], { keys: ["Alt"] });
    }
    const now = await middle();
    assert.ok(Math.abs(now[0] - x) <= 1.5 && Math.abs(now[1] - y) <= 1.5, `shape ${i} is at ${now} instead of ${[x, y]}`);
  };
  const onFrame = async (at: Spot) => assert.ok(
    await page.evaluate(([x, y]) => document.elementFromPoint(x!, y!)!.hasAttribute("data-edge"), at as [number, number]),
    "the press is on the frame");
  return { chosen, size, put, onFrame };
}

/**
 * The frame of the selected shape reaches out of it. Whatever else is there is still taken
 * by a press, with the mouse and with a finger: a shape that touches it, and a small one on
 * top of it, also when the selected one is turned. `add` is the button for one more shape.
 */
export async function theFrameGivesWayToOtherShapes(page: Page, scene: SceneUnderTest, add: string) {
  const { text, entry, angle, place, choose, open, name, back, moved } = hands(page, scene);
  const { list, box, app } = scene;
  const [big, side, small] = [0, 1, 2] as const;
  const { chosen, size, put, onFrame } = await layout(page, scene, add);
  /** A press and a drag at `spot`, while the big shape is selected, are for shape `i`. */
  const isFor = async (i: number, spot: () => Promise<Spot>, what: string) => {
    await choose(i);
    const was = await place();
    const names = await page.locator(list + " bdi").allTextContents();
    for (const hand of ["the mouse", "a finger"] as const) {
      await choose(big);
      const at = await spot();
      await onFrame(at);
      if (hand === "the mouse") await page.mouse.click(at[0], at[1]);
      else await finger(page, at);
      await chosen(i);
      await page.locator("#pdfViewport:focus").waitFor();
      assert.ok(await text.isHidden(), `${what}, ${hand}`);
      assert.deepEqual(await place(), was, `${what}, ${hand}`);
      // The next letter is for the shape that was pressed.
      await page.keyboard.type("n");
      await page.keyboard.press("Escape");
      await name(i, "n");
      await name(big, names[big]!);
      await page.locator(`#${app}Undo:enabled`).click();
      await name(i, names[i]!);

      await choose(big);
      await onFrame(await spot());
      if (hand === "the mouse") await dragFrom(page, await spot(), 40, 30);
      else await finger(page, await spot(), 40);
      await chosen(i);
      await moved(was, `${what}, ${hand}`);
      await back(was);
    }
  };

  await size(small, 40, 40);
  await put(small, [520, 330]);
  await size(side, 160, 70);
  await put(side, [440, 200]);
  await size(big, 200, 80);
  await put(big, [260, 200]);

  // The second shape begins where the first one ends.
  const right = () => pointOf(page, box, angle, [1, 0.25], [4, 0]);
  await isFor(side, right, "a shape that touches it");

  // The small one lies on the lower edge of the big one, half of it outside.
  await choose(big);
  const canvas = await wholePage(page);
  const low = await pointOf(page, box, angle, [0.2, 1]);
  await put(small, [low[0] - canvas.x, low[1] - canvas.y]);
  const within = () => pointOf(page, box, angle, [0.2, 1], [0, -3]);
  const beyond = () => pointOf(page, box, angle, [0.2, 1], [0, 4]);
  await isFor(small, within, "a small shape on top, inside");
  await isFor(small, beyond, "a small shape on top, outside");

  // While text is typed the inner side of the edge belongs to it, the outer one does not.
  await choose(big);
  const lying = await place();
  const old = (await entry(big).locator("bdi").textContent())!;
  await open();
  await page.keyboard.type("+");
  await onFrame(await within());
  await dragFrom(page, await within(), 40, 30);
  await chosen(big);
  await moved(lying, "the edge of the text being typed");
  await back(lying);
  await open();
  await page.keyboard.type("+");
  const out = await beyond();
  await onFrame(out);
  await page.mouse.click(out[0], out[1]);
  await chosen(small);
  await name(big, old + "++");
  await page.locator(`#${app}Undo:enabled`).click();
  await name(big, old + "+");
  await page.locator(`#${app}Undo:enabled`).click();
  await name(big, old);

  // Where nothing else is, the frame moves its shape, and a tap opens its text.
  await choose(big);
  const bare = () => pointOf(page, box, angle, [0.2, 0], [0, -4]);
  await finger(page, await bare(), 40);
  await moved(lying, "a finger beside the edge");
  await back(lying);
  await finger(page, await bare());
  await page.locator("#sceneText:focus").waitFor();
  await page.keyboard.press("Escape");
  await text.waitFor({ state: "hidden" });

  // Turned, with the small one on its edge.
  await dragBy(page, `#${app}RotateHandle`, 42, 22);
  assert.ok((await place())[4]! > 20, `turned to ${(await place())[4]}`);
  const edge = await pointOf(page, box, angle, [0.2, 1]);
  const next = await pointOf(page, box, angle, [0.2, 1], [0, 1]);
  const from = await wholePage(page);
  await put(small, [edge[0] - from.x, edge[1] - from.y]);
  await isFor(small, within, "a small shape on top of a turned one, inside");
  await isFor(small, beyond, "a small shape on top of a turned one, outside");
  // Then beside it: only one corner touches the edge.
  const way = [next[0] - edge[0], next[1] - edge[1]] as const;
  const far = 20 * (Math.abs(way[0]) + Math.abs(way[1]));
  const centre = [edge[0] - from.x + way[0] * far, edge[1] - from.y + way[1] * far] as const;
  await put(small, centre);
  const corner = async (): Promise<Spot> => {
    const at = await wholePage(page);
    return [
      at.x + centre[0] - 20 * Math.sign(way[0]) + way[0] * 4,
      at.y + centre[1] - 20 * Math.sign(way[1]) + way[1] * 4,
    ];
  };
  await isFor(small, corner, "a shape that touches a turned one");
}

/**
 * A text box on a card: its frame moves the text box and leaves the card where it is, with
 * the mouse and with a finger, selected or while its text is typed, and turned. Away from
 * the frame a press takes the card.
 */
export async function theFrameHoldsATextOnACard(page: Page, scene: SceneUnderTest, add: string) {
  const { text, entry, angle, place, choose, open, name, back, moved } = hands(page, scene);
  const { box, app } = scene;
  const { chosen, size, put, onFrame } = await layout(page, scene, add);
  const [card, aside, note] = [0, 1, 2] as const;
  await size(note, 120, 30);
  await put(note, [520, 330]);
  await size(aside, 160, 70);
  await put(aside, [560, 200]);
  await size(card, 300, 200);
  await put(card, [260, 200]);
  const lying = await place();
  await put(note, [260, 200]);
  await open();
  const own = await text.inputValue();
  await page.keyboard.press("Escape");
  await text.waitFor({ state: "hidden" });
  const old = (await entry(note).locator("bdi").textContent())!;
  const beside = () => pointOf(page, box, angle, [0.2, 0], [0, -4]);

  for (const turned of [false, true]) {
    if (turned) {
      await dragBy(page, `#${app}RotateHandle`, 30, 15);
      assert.ok((await place())[4]! > 20, `turned to ${(await place())[4]}`);
    }
    const was = await place();
    for (const hand of ["the mouse", "a finger"] as const) {
      for (const typing of [false, true]) {
        const how = `${hand}, ${typing ? "typing" : "selected"}, turned by ${was[4]}`;
        if (typing) {
          await open();
          await page.keyboard.press("ControlOrMeta+End");
          await page.keyboard.type("+");
        }
        const at = await beside();
        await onFrame(at);
        if (hand === "the mouse") await dragFrom(page, at, 40, 30);
        else await finger(page, at, 40);
        await chosen(note);
        await moved(was, how);
        await choose(card);
        assert.deepEqual(await place(), lying, `the card stays: ${how}`);
        await choose(note);
        await back(was);
        if (typing) {
          await name(note, own + "+");
          await page.locator(`#${app}Undo:enabled`).click();
          await name(note, old);
        }
      }
    }
    // A tap and a double-click there open the text of the box, not that of the card.
    for (const press of [
      async () => finger(page, await beside()),
      async () => { const at = await beside(); await page.mouse.dblclick(at[0], at[1]); },
    ]) {
      await press();
      await page.locator("#sceneText:focus").waitFor();
      await chosen(note);
      assert.equal(await text.inputValue(), own);
      await page.keyboard.press("Escape");
      await text.waitFor({ state: "hidden" });
    }
    const away = await pointOf(page, box, angle, [0.2, 0], [0, -20]);
    await page.mouse.click(away[0], away[1]);
    await chosen(card);
    await choose(note);
  }
}

/** Another button than the main one on the frame neither ends the typing nor moves anything. */
export async function theFrameTakesOnlyTheMainButton(page: Page, scene: SceneUnderTest) {
  const { text, angle, place, choose, open } = hands(page, scene);
  await page.evaluate(() => window.addEventListener("contextmenu", ev => ev.preventDefault()));
  await choose(0);
  const start = await place();
  await open();
  await page.keyboard.press("ControlOrMeta+End");
  const old = await text.inputValue();
  await page.keyboard.type("a");
  for (const off of [-1, 4]) {
    const at = await pointOf(page, scene.box, angle, [0.3, 0], [0, -off]);
    assert.equal(await cursorAt(page, at), "move");
    await page.mouse.click(at[0], at[1], { button: "right" });
    await twoFrames(page);
    await page.mouse.move(at[0], at[1]);
    await page.mouse.down({ button: "right" });
    await page.mouse.move(at[0] + 40, at[1] + 30, { steps: 3 });
    await page.mouse.up({ button: "right" });
    await twoFrames(page);
    await page.locator("#sceneText:focus").waitFor();
    assert.deepEqual(await place(), start);
  }
  await page.keyboard.type("b");
  assert.equal(await text.inputValue(), old + "ab");
}

/** In a diagram the wheel moves and zooms the page over the frame as beside it. */
export async function theWheelWorksOverTheFrame(page: Page, scene: SceneUnderTest) {
  const { angle, choose, open } = hands(page, scene);
  await choose(0);
  const top = () => page.locator(scene.box).evaluate(el => parseFloat((el as HTMLElement).style.top));
  const zoom = () => num(page, "#rosoomEditor", "data-rosoom-zoom");
  for (const typing of [false, true]) {
    if (typing) await open();
    const at = await pointOf(page, scene.box, angle, [0.3, 1], [0, 4]);
    assert.equal(await cursorAt(page, at), "move");
    const was = await top();
    const scrolled = await page.evaluate(() => scrollY);
    await page.mouse.move(at[0], at[1]);
    await page.mouse.wheel(0, 30);
    await page.waitForFunction(
      ([sel, was]) => Math.abs(parseFloat(document.querySelector<HTMLElement>(sel as string)!.style.top) - (was as number) + 30) < 2,
      [scene.box, was] as const);
    assert.equal(await page.evaluate(() => scrollY), scrolled, "the window stays");

    const again = await pointOf(page, scene.box, angle, [0.3, 1], [0, 4]);
    const before = await zoom();
    await page.mouse.move(again[0], again[1]);
    await page.keyboard.down("Control");
    await page.mouse.wheel(0, -100);
    await page.keyboard.up("Control");
    await page.waitForFunction(
      was => Number(document.querySelector("#rosoomEditor")?.getAttribute("data-rosoom-zoom")) > was, before);
    if (typing) await page.locator("#sceneText:focus").waitFor();
  }
}

/** A text the document refused stays open. It moves with its shape, and is not lost. */
export async function aRefusedTextMovesWithItsShape(page: Page, scene: SceneUnderTest, tooMuch: string) {
  const { text, angle, place, choose, open, name, back, moved } = hands(page, scene);
  await choose(0);
  const start = await place();
  await open();
  await text.fill(tooMuch);
  await page.getByText(/could not take this text/).first().waitFor({ state: "attached" });
  const field = (await page.locator(".scene-text").boundingBox())!;
  const from = await pointOf(page, scene.box, angle, [0.3, 0], [0, 1]);
  const canvas = await wholePage(page);
  await dragFrom(page, from, 40, 30);
  await moved(start, "the edge of a refused text");
  assert.equal(await text.inputValue(), tooMuch);
  assert.ok(await text.isVisible());
  await page.waitForFunction(
    ([x, left]) => {
      const now = document.querySelector(".scene-text")!.getBoundingClientRect().x;
      return now - document.querySelector("#engineCanvas")!.getBoundingClientRect().x > (x as number) - (left as number) + 10;
    }, [field.x, canvas.x] as const);
  await open();
  await text.fill("fits");
  await name(0, "fits");
  await page.keyboard.press("Escape");
  await text.waitFor({ state: "hidden" });
  await page.locator(`#${scene.app}Undo:enabled`).click();
  await back(start);
}

/** The picture of the page the engine drew, once it is the same five times in a row. */
async function keepPicture(page: Page, name: string) {
  await page.evaluate(() => { (window as any).samePicture = { last: "", times: 0 }; });
  await page.waitForFunction(name => {
    const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
    const seen = (window as any).samePicture as { last: string; times: number };
    const now = `${canvas.width}x${canvas.height} ${canvas.toDataURL()}`;
    seen.times = now === seen.last ? seen.times + 1 : 1;
    seen.last = now;
    if (seen.times < 5) return false;
    const { data } = canvas.getContext("2d")!.getImageData(0, 0, canvas.width, canvas.height);
    ((window as any).pictures ??= {})[name] = { w: canvas.width, h: canvas.height, data };
    return true;
  }, name, { polling: 100 });
}

/** How the picture is now, next to the one kept as `name`. The part around `box`, in parts
 * of the picture, is left out: that is where the text changed. */
async function besideKept(page: Page, name: string, box?: number[]) {
  return page.evaluate(([name, box]) => {
    const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
    const [w, h] = [canvas.width, canvas.height];
    const old = (window as any).pictures[name as string] as { w: number; h: number; data: Uint8ClampedArray };
    const seen = { size: [w, h], was: [old.w, old.h], other: 0, inText: 0, first: null as number[] | null, colours: 0 };
    if (w !== old.w || h !== old.h) return seen;
    const { data } = canvas.getContext("2d")!.getImageData(0, 0, w, h);
    const [left, top, right, bottom] = (box as number[] | undefined) ?? [2, 2, 2, 2];
    const colours = new Set<number>();
    for (let i = 0; i < data.length; i += 4) {
      const [x, y] = [(i / 4) % w, Math.floor(i / 4 / w)];
      const same = [0, 1, 2, 3].every(c => data[i + c] === old.data[i + c]);
      if (x >= left! * w && x <= right! * w && y >= top! * h && y <= bottom! * h) {
        if (!same) seen.inText += 1;
        continue;
      }
      colours.add((data[i]! << 16) | (data[i + 1]! << 8) | data[i + 2]!);
      if (same) continue;
      seen.other += 1;
      seen.first ??= [x, y];
    }
    seen.colours = colours.size;
    return seen;
  }, [name, box] as const);
}

/** A text entered again shows at once when nothing was changed, and after its shape was moved
 * only once the engine has said where it is now: never at the old place. In both languages. */
export async function aTextEnteredAgainIsNotShownWhereItWas(page: Page, scene: { list: string; box: string }) {
  const field = page.locator(".scene-text");
  const opacity = () => field.evaluate((el: HTMLElement) => el.style.opacity);
  const leave = async () => {
    await page.keyboard.press("Escape");
    await page.locator("#sceneText").waitFor({ state: "hidden" });
  };
  for (const lang of ["ar", "en"]) {
    await setLang(page, lang);
    await page.locator(scene.list).nth(1).click();
    await page.locator(scene.list).first().click();
    await page.locator(scene.box).waitFor();
    await openText(page);
    await textIsOver(page, scene.box);
    await leave();

    let letGo = await holdWorker(page);
    await openText(page);
    assert.equal(await opacity(), "1", lang + ": nothing was changed");
    await leave();
    await letGo();

    const engine = page.locator("#enginePanel");
    const rev = Number(await engine.getAttribute("data-engine-rev"));
    const old = (await page.locator(scene.box).boundingBox())!.x;
    await page.locator("#pdfViewport").focus();
    await page.keyboard.press("ArrowRight");
    await page.locator(`#enginePanel[data-engine-rev="${rev + 1}"]`).waitFor();
    assert.ok((await page.locator(scene.box).boundingBox())!.x > old + 1, lang + ": the shape was moved");
    letGo = await holdWorker(page);
    await openText(page);
    assert.equal(await opacity(), "0", lang + ": the field is not shown where the text was");
    await letGo();
    await textIsOver(page, scene.box);
    await leave();
  }
}

/** Where the letters being typed, or those of the copy left behind, are on the page. */
async function lettersOn(page: Page, frame: ".scene-text" | ".scene-text-left") {
  return page.evaluate(frame => {
    const at = document.querySelector(frame + " textarea")!.getBoundingClientRect();
    const on = document.querySelector("#engineCanvas")!.getBoundingClientRect();
    return [at.x - on.x, at.y - on.y, at.width, at.height];
  }, frame);
}

/** The letters of the copy are where they were typed. */
async function lettersStay(page: Page, typed: number[], how: string) {
  const left = await lettersOn(page, ".scene-text-left");
  assert.ok(typed.every((px, i) => Math.abs(px - left[i]!) < 1), `${how}: typed at ${typed}, left at ${left}`);
}

/** The text of the first shape stands at the top of a higher box. Left before the page is drawn
 * without the old text, what was typed stays at the top. In both languages. */
export async function aTextLeftAtTheTopStaysThere(page: Page, scene: { list: string; box: string }) {
  for (const [lang, typed] of [["ar", " نص"], ["en", " abc"]] as const) {
    await setLang(page, lang);
    await page.locator(scene.list).nth(1).click();
    await page.locator(scene.list).first().click();
    await page.locator(scene.box).waitFor();
    await wholePage(page);
    const letGo = await holdWorker(page, "the picture");
    await openText(page);
    await textIsOver(page, scene.box);
    await page.keyboard.press("End");
    await page.keyboard.type(typed);
    const at = await lettersOn(page, ".scene-text");
    const room = await page.locator(".scene-text").evaluate(el => {
      const [box, letters] = [el, el.querySelector("textarea")!].map(e => e.getBoundingClientRect());
      return [letters!.top - box!.top, box!.bottom - letters!.bottom];
    });
    assert.ok(room[1]! > room[0]! + 20, `${lang}: the text is at the top: ${room}`);
    await page.keyboard.press("Escape");
    await page.locator(".scene-text-left.covers").waitFor();
    await lettersStay(page, at, lang);
    await letGo();
    await page.locator(".scene-text-left").waitFor({ state: "detached" });
  }
}

/** Typing is over before the engine has said how the text looks, and then before the page is
 * drawn without the old text. What was typed is seen all the same until the page has it, and
 * the old text is not: a copy of the field is over it all the time. In both languages. */
export async function typedTextStaysWhenTheEngineIsLate(page: Page, scene: { list: string; box: string }) {
  for (const [lang, typed] of [["ar", " نص"], ["en", " abc"]] as const) {
    await setLang(page, lang);
    for (const late of ["the look", "the picture"]) {
      const how = `${lang}, without ${late}`;
      // Coming from another shape, the look of this text is not known yet.
      await page.locator(scene.list).nth(1).click();
      await page.locator(scene.list).first().click();
      await page.locator(scene.box).waitFor();
      await wholePage(page);
      await keepPicture(page, how);
      const letGo = await holdWorker(page, late === "the look" ? "now" : "the picture");
      await openText(page);
      const opacity = () => page.locator(".scene-text").evaluate((el: HTMLElement) => el.style.opacity);
      if (late === "the picture") {
        await page.waitForFunction(() => (window as unknown as { __isHeld: () => boolean }).__isHeld());
        await page.waitForFunction(() => document.querySelector<HTMLElement>(".scene-text")!.style.opacity === "1");
      } else {
        assert.equal(await opacity(), "0", how);
      }
      await page.keyboard.press("End");
      await page.keyboard.type(typed);
      const text = await page.locator("#sceneText").inputValue();
      assert.ok(text.endsWith(typed), text);
      const letters = await lettersOn(page, ".scene-text");

      // From leaving the text on: whether a copy was there, and what is seen without one.
      await page.evaluate(name => {
        const old = (window as any).pictures[name] as { w: number; h: number; data: Uint8ClampedArray };
        const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
        const watch = { copies: [] as string[], old: 0, looks: 0, on: true };
        (window as any).lateWatch = watch;
        const look = () => {
          if (!watch.on) return;
          if (!document.querySelector<HTMLElement>(".scene-text")!.hidden) return;
          watch.looks += 1;
          if (document.querySelector(".scene-text-left")) return;
          const { data } = canvas.getContext("2d")!.getImageData(0, 0, canvas.width, canvas.height);
          if (canvas.width === old.w && canvas.height === old.h && data.every((v, i) => v === old.data[i])) watch.old += 1;
        };
        const field = document.querySelector(".scene-text")!;
        new MutationObserver(all => {
          for (const node of all.flatMap(m => [...m.addedNodes])) {
            if (node instanceof HTMLElement && node.matches(".scene-text-left")) watch.copies.push(node.querySelector("textarea")!.value);
          }
          look();
        }).observe(field.parentElement!, { childList: true, subtree: true, attributes: true, attributeFilter: ["hidden"] });
        const frame = () => {
          look();
          if (watch.on) requestAnimationFrame(frame);
        };
        requestAnimationFrame(frame);
      }, how);
      await page.keyboard.press("Escape");
      await page.locator("#sceneText").waitFor({ state: "hidden" });
      await twoFrames(page);
      assert.equal(await page.locator(".scene-text-left").count(), 1, how + ": a copy stands in for the text");
      const seen = await page.evaluate(sel => {
        const copy = document.querySelector<HTMLElement>(".scene-text-left")!;
        const area = copy.querySelector("textarea")!;
        const [at, on, letters] = [copy, document.querySelector(sel)!, area].map(el => el.getBoundingClientRect());
        const look = getComputedStyle(copy);
        return {
          off: [at!.x + at!.width / 2 - on!.x - on!.width / 2, at!.y + at!.height / 2 - on!.y - on!.height / 2],
          size: [letters!.width, letters!.height], text: area.value, dir: area.dir,
          align: getComputedStyle(area).textAlign, opacity: look.opacity, back: look.backgroundColor, ink: getComputedStyle(area).color,
        };
      }, scene.box);
      const said = `${how}: ${JSON.stringify(seen)}`;
      assert.equal(seen.text, text, said);
      assert.ok(seen.off.every(by => Math.abs(by) < 6), said);
      assert.ok(seen.size.every(px => px > 8), said);
      if (late === "the look") assert.equal(seen.align, "center", said);
      else await lettersStay(page, letters, how);
      assert.ok(seen.opacity === "1" && /^rgb\(/.test(seen.back) && seen.back !== seen.ink, said);
      // The page below it is still the one from before the typing.
      const below = await besideKept(page, how);
      assert.deepEqual([below.other, below.inText], [0, 0], how + ": " + JSON.stringify(below));

      await letGo();
      await page.locator(".scene-text-left").waitFor({ state: "detached" });
      assert.ok((await besideKept(page, how)).other > 20, how + ": the page has the letters");
      await twoFrames(page);
      const watched = await page.evaluate(() => {
        const { copies, old, looks } = Object.assign((window as any).lateWatch, { on: false });
        return { copies, old, looks };
      });
      assert.deepEqual(watched.copies, [text], how + ": one copy");
      assert.ok(watched.looks > 1, how);
      assert.equal(watched.old, 0, `${how}: the old text was seen in ${watched.old} of ${watched.looks} looks`);
    }
  }

  // The engine stops for good: no picture will come, so nothing may hide the page any more.
  await holdWorker(page);
  await openText(page);
  await page.keyboard.type(" z");
  await page.keyboard.press("Escape");
  await page.locator(".scene-text-left.covers").waitFor({ state: "attached" });
  await page.evaluate(() => {
    const post = Worker.prototype.postMessage;
    (window as unknown as { __break: () => number }).__break();
    // The one started in its place breaks too.
    Worker.prototype.postMessage = function (this: Worker) {
      Worker.prototype.postMessage = post;
      setTimeout(() => this.dispatchEvent(new Event("error", { cancelable: true })));
    } as typeof post;
  });
  await page.locator('#enginePanel[data-engine-status="stopped"]').waitFor();
  await page.locator(".scene-text-left.covers").waitFor({ state: "detached" });
}

/** However typing ends, the page is drawn again in the size and place it had: nothing but
 * the text is different. `empty` is a place on the page with nothing on it, in parts of the
 * page. `sized` says how many pixels the picture has to have now. */
export async function thePictureKeepsItsSize(
  page: Page,
  scene: { list: string; box: string; app: string },
  empty: [number, number],
  sized: () => Promise<number[]>,
  zoom?: () => Promise<unknown>,
) {
  const select = async () => {
    const first = page.locator(scene.list).first();
    if (await first.getAttribute("aria-pressed") !== "true") await first.click();
    await page.locator(scene.box).waitFor();
  };
  const type = async (how: string, leave: () => Promise<unknown>, enter = () => openText(page) as Promise<unknown>) => {
    await select();
    await wholePage(page);
    await keepPicture(page, how);
    const room = await page.evaluate(sel => {
      const on = document.querySelector("#engineCanvas")!.getBoundingClientRect();
      const at = document.querySelector(sel)!.getBoundingClientRect();
      return [
        (at.left - on.left - 20) / on.width, (at.top - on.top - 40) / on.height,
        (at.right - on.left + 20) / on.width, (at.bottom - on.top + 70) / on.height,
      ];
    }, scene.box);
    await enter();
    await page.locator("#sceneText:focus").waitFor();
    await page.keyboard.press("End");
    await page.keyboard.type(" abc");
    await leave();
    await page.locator("#sceneText").waitFor({ state: "hidden" });
    // The copy of the field goes away once the page has the text.
    await page.locator(".scene-text-left").waitFor({ state: "detached" });
    // At once, and also when nothing more is drawn.
    for (const when of ["at once", "later"]) {
      const seen = await besideKept(page, how, room);
      const said = `${how}, ${when}: ${JSON.stringify(seen)}`;
      assert.deepEqual(seen.size, await sized(), said);
      assert.equal(seen.other, 0, said);
      assert.ok(seen.inText > 20, "the typed letters are there: " + said);
      assert.ok(seen.colours > 2, "there is more on the page than the text: " + said);
      await keepPicture(page, how + " after");
    }
  };
  const escape = () => page.keyboard.press("Escape");

  await type("Escape", escape, async () => {
    const at = (await page.locator(scene.box).boundingBox())!;
    await page.mouse.dblclick(at.x + at.width / 2, at.y + at.height / 2);
  });
  const save = () => Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
  // The first saved copy puts a button to download it again above the page. While the button
  // takes no room, nothing but the text may be different after that save either.
  await page.evaluate(() => {
    const sheet = document.styleSheets[0]!;
    sheet.insertRule("#retryDownload { position: absolute !important; pointer-events: none; }", sheet.cssRules.length);
  });
  await type("the first Save", save);
  await page.locator("#retryDownload").waitFor();
  await page.evaluate(() => {
    const sheet = document.styleSheets[0]!;
    sheet.deleteRule(sheet.cssRules.length - 1);
  });
  // A diagram or slide fills the room that is left, so its picture is smaller from then on.
  await twoFrames(page);
  const smaller = await sized();
  await page.waitForFunction(([w, h]) => {
    const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
    return canvas.width === w && canvas.height === h;
  }, smaller);
  await type("Save", save);
  await type("a click elsewhere", async () => {
    const on = (await page.locator("#engineCanvas").boundingBox())!;
    await page.mouse.click(on.x + on.width * empty[0], on.y + on.height * empty[1]);
  });

  // A window of another size, and back again.
  const before = page.viewportSize()!;
  await select();
  await wholePage(page);
  await keepPicture(page, "the window");
  await watchFrames(page);
  const resize = async (size: { width: number; height: number }) => {
    await page.setViewportSize(size);
    await twoFrames(page);
    const want = await sized();
    await page.waitForFunction(([w, h]) => {
      const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
      return canvas.width === w && canvas.height === h;
    }, want);
  };
  await resize({ width: before.width - 160, height: before.height - 60 });
  await type("Escape in a smaller window", escape);
  await page.locator(`#${scene.app}Undo:enabled`).click();
  await resize(before);
  await wholePage(page);
  await page.waitForFunction(() => {
    const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
    const old = (window as any).pictures["the window"] as { w: number; h: number; data: Uint8ClampedArray };
    if (canvas.width !== old.w || canvas.height !== old.h) return false;
    const { data } = canvas.getContext("2d")!.getImageData(0, 0, old.w, old.h);
    return data.every((v, i) => v === old.data[i]);
  }).catch(async cause => {
    throw new Error("back in the first window: " + JSON.stringify(await besideKept(page, "the window")), { cause });
  });
  await neverEmpty(page, "a window of another size and back");

  if (zoom) {
    await zoom();
    await type("Escape at another zoom", escape);
  }
  // The browser's own zoom: fewer and larger CSS pixels.
  await page.evaluate(() => Object.defineProperty(window, "devicePixelRatio", { configurable: true, value: 1.25 }));
  await resize({ width: before.width / 1.25, height: before.height / 1.25 });
  await type("Escape with the browser zoomed in", escape);
}

/** From now on, note for each Undo or Redo key whether the page took it. */
export async function watchStepKeys(page: Page) {
  await page.evaluate(() => {
    const taken: boolean[] = [];
    Object.assign(window, { __stepKeys: taken });
    // Added after the page's own listener, so it hears of a key after that one.
    window.addEventListener("keydown", ev => {
      if (/^Key[ZY]$/.test(ev.code)) taken.push(ev.defaultPrevented);
    });
  });
}

/** Press `keys`. With `taken` the page has to use them, else they stay with the browser. "ئ"
 * and "غ" are the keys marked Z and Y under an Arabic layout, with Ctrl. */
export async function pressStep(page: Page, keys: string, taken = true) {
  await page.evaluate(() => { (window as unknown as { __stepKeys: boolean[] }).__stepKeys.length = 0; });
  const code = ({ "ئ": "KeyZ", "غ": "KeyY" } as Record<string, string>)[keys];
  if (code) {
    await page.evaluate(([key, code]) => (document.activeElement ?? document.body).dispatchEvent(
      new KeyboardEvent("keydown", { key, code, ctrlKey: true, bubbles: true, cancelable: true })), [keys, code] as const);
  } else {
    await page.keyboard.press(keys);
  }
  await page.waitForFunction(() => (window as unknown as { __stepKeys: boolean[] }).__stepKeys.length > 0);
  const list = await page.evaluate(() => (window as unknown as { __stepKeys: boolean[] }).__stepKeys);
  const focus = await page.evaluate(() => document.activeElement?.id || document.activeElement?.tagName);
  assert.deepEqual(list, [taken], `${keys} with the focus on ${focus}`);
}

/** The buttons `undo` and `redo` name their keys, and the page its name `area`, in both languages. */
export async function stepButtonsNameTheirKeys(page: Page, undo: string, redo: string, area: string) {
  const mac = await page.evaluate(() => /^(Mac|iP)/.test(navigator.platform));
  for (const lang of ["ar", "en"] as const) {
    if (await page.evaluate(() => document.documentElement.lang) !== lang) {
      await page.locator(`#langToggle[data-lang="${lang}"]`).click();
    }
    await page.locator(`html[lang="${lang}"]`).waitFor();
    const words = JSON.parse(readFileSync(`crates/maktab-web/locales/${lang}.json`, "utf8")) as Record<string, string>;
    for (const [id, name, keys, all] of [
      [undo, words.pdfUndo, mac ? "⌘Z" : "Ctrl+Z", "Control+Z Meta+Z"],
      [redo, words.pdfRedo, mac ? "⇧⌘Z" : "Ctrl+Y", "Control+Y Control+Shift+Z Meta+Shift+Z"],
    ] as const) {
      const want = `${name} (\u2066${keys}\u2069)`;
      await page.locator(`#tip-${id} .tip-text`).getByText(want, { exact: true }).waitFor({ state: "attached" });
      assert.equal(await page.locator("#" + id).getAttribute("aria-label"), want);
      assert.equal(await page.locator("#" + id).getAttribute("aria-keyshortcuts"), all);
    }
    assert.ok(words[area]);
    await page.getByRole("group", { name: words[area], exact: true }).and(page.locator("#pdfViewport")).waitFor();
  }
}

/** Undo and Redo by the keys in a deck or a diagram that was just opened, with a shape
 * selected: from each of `places`, and never out of a field that is typed in. */
export async function theKeysUndoAndRedo(page: Page, editor: {
  undo: string, redo: string, rev: () => Promise<number>, isRev: (rev: number) => Promise<unknown>,
  /** The name of the page, and the button that deletes a shape. */
  area: string, remove: string,
  /** The list of shapes, and buttons and controls that can have the focus. */
  places: string[],
  /** A field for a number, and fields for text. */
  size: string, typed: string[],
}) {
  const start = await page.locator("#shapeFill").inputValue();
  const other = "#fff0c0";
  assert.notEqual(start, other);
  let rev = await editor.rev();
  const fillIs = async (want: string) => {
    await page.waitForFunction(want =>
      (document.getElementById("shapeFill") as HTMLInputElement | null)?.value === want, want);
    await editor.isRev(rev);
  };
  const choose = async (color: string) => {
    await page.locator("#shapeFill").fill(color);
    await page.locator("#shapeFill").dispatchEvent("change");
    rev += 1;
  };
  const paint = async (color = other) => {
    await choose(color);
    await fillIs(color);
  };
  const step = async (keys: string, want: string) => {
    await pressStep(page, keys);
    rev += 1;
    await fillIs(want);
  };
  await watchStepKeys(page);
  await stepButtonsNameTheirKeys(page, editor.undo, editor.redo, editor.area);
  // Nothing to take back yet: nothing happens, also not in the browser.
  await page.locator("#pdfViewport").focus();
  await pressStep(page, "Control+z");
  await fillIs(start);

  // Right after the very first edit the button is still off, and the key counts all the same.
  const first = await holdWorker(page);
  await choose(other);
  assert.ok(await page.locator("#" + editor.undo).isDisabled());
  await pressStep(page, "Control+z");
  await first();
  rev += 1;
  await fillIs(start);

  // A text is one step once it is left, with Escape or with a click elsewhere.
  const item = page.locator(editor.places[0]!).first();
  const name = await item.textContent();
  for (const leave of ["Escape", "click"]) {
    await openText(page);
    await page.keyboard.type("zz yy");
    await item.getByText("zz yy").waitFor();
    if (leave === "Escape") {
      await page.keyboard.press("Escape");
    } else {
      const canvas = (await page.locator("#engineCanvas").boundingBox())!;
      await page.mouse.click(canvas.x + canvas.width - 8, canvas.y + canvas.height - 8);
    }
    await page.locator("#sceneText").waitFor({ state: "hidden" });
    await pressStep(page, "Control+z");
    await page.locator(`#${editor.redo}:enabled`).waitFor();
    await page.locator(`#${editor.undo}:disabled`).waitFor();
    await page.waitForFunction(([sel, name]) => document.querySelector(sel!)?.textContent === name, [editor.places[0], name] as const);
    await item.click();
    await page.locator("#shapeFill:enabled").waitFor();
    rev = await editor.rev();
    await fillIs(start);
  }

  // A button that turns itself off with a click does not keep the keys to itself.
  await paint();
  await page.locator("#shapeNoFill").click();
  rev += 1;
  await editor.isRev(rev);
  await page.locator("#shapeNoFill:disabled").waitFor();
  await step("Control+z", other);
  await step("Control+z", start);
  const count = await page.locator(editor.places[0]!).count();
  const counts = async (want: number) => {
    await page.waitForFunction(([sel, want]) => document.querySelectorAll(sel as string).length === want, [editor.places[0], want] as const);
    await editor.isRev(rev);
  };
  await page.locator(editor.remove).click();
  rev += 1;
  await counts(count - 1);
  await page.locator(editor.remove + ":disabled").waitFor();
  await pressStep(page, "Control+z");
  rev += 1;
  await counts(count);
  await item.click();
  await page.locator("#shapeFill:enabled").waitFor();
  await fillIs(start);

  // Quick presses all count, by the keys and with the buttons. One too many is forgotten.
  const last = "#405060";
  for (const color of [other, "#102030", last]) await paint(color);
  for (let i = 0; i < 4; i++) await page.keyboard.press("Control+z");
  rev += 3;
  await fillIs(start);
  let release = await holdWorker(page);
  for (let i = 0; i < 3; i++) await pressStep(page, "Control+y");
  await release();
  rev += 3;
  await fillIs(last);
  release = await holdWorker(page);
  for (let i = 0; i < 3; i++) await page.locator("#" + editor.undo).click();
  await release();
  rev += 3;
  await fillIs(start);

  // Undo and Redo in line are done in the order they were pressed.
  release = await holdWorker(page);
  for (const keys of ["Control+y", "Control+y", "Control+z", "Control+y"]) await pressStep(page, keys);
  await release();
  rev += 4;
  await fillIs("#102030");
  // Who starts to type does not mean the Undo in line for that.
  release = await holdWorker(page);
  for (let i = 0; i < 2; i++) await pressStep(page, "Control+z");
  await openText(page);
  await page.keyboard.type("qq");
  await release();
  await item.getByText("qq").waitFor();
  await page.waitForFunction(want =>
    (document.getElementById("shapeFill") as HTMLInputElement | null)?.value === want, other);
  await page.waitForTimeout(300);
  assert.equal(await page.locator("#shapeFill").inputValue(), other);
  await page.keyboard.press("Escape");
  await page.locator("#sceneText").waitFor({ state: "hidden" });
  for (let i = 0; i < 2; i++) await pressStep(page, "Control+z");
  await page.locator(`#${editor.undo}:disabled`).waitFor();
  await page.waitForFunction(([sel, name]) => document.querySelector(sel!)?.textContent === name, [editor.places[0], name] as const);
  rev = await editor.rev();
  await fillIs(start);

  // The Undo button turns itself off with the last step. The keys work on after it.
  await paint();
  await page.locator(`#${editor.undo}:enabled`).focus();
  await page.keyboard.press("Enter");
  rev += 1;
  await fillIs(start);
  await page.locator("#pdfViewport:focus").waitFor();
  await step("Control+y", other);
  await step("Control+z", start);

  for (const place of ["#pdfViewport", ...editor.places]) {
    await paint();
    const el = page.locator(place).first();
    await el.focus();
    assert.ok(await el.evaluate(el => el === document.activeElement), place);
    await step("Control+z", start);
    await step("Control+y", other);
    await step("Control+z", start);
  }
  await page.locator("#pdfViewport").focus();
  await step("Control+Shift+z", other);
  await step("Meta+z", start);
  await step("Meta+Shift+z", other);
  await step("ئ", start);
  await step("غ", other);

  // A number that is half typed is the browser's to undo. One that is done is not.
  await page.locator(editor.size).click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type("7");
  await pressStep(page, "Control+z", false);
  await fillIs(other);
  await page.keyboard.press("Escape");
  await step("Control+z", start);
  await step("Control+y", other);
  // So are the words in the palette, and in any text.
  await page.keyboard.press("Control+k");
  await page.locator("#commandInput:focus").waitFor();
  await page.keyboard.type("a");
  await pressStep(page, "Control+z", false);
  await page.keyboard.press("Escape");
  await page.locator("#commandInput").waitFor({ state: "hidden" });
  await fillIs(other);
  const still = async () => {
    await page.waitForTimeout(300);
    assert.equal(await page.locator("#shapeFill").inputValue(), other);
  };
  await openText(page);
  await page.keyboard.type("ab");
  await pressStep(page, "Control+z", false);
  await still();
  await page.keyboard.press("Escape");
  for (const field of editor.typed) {
    await page.locator(field).focus();
    await page.keyboard.type("ab");
    await pressStep(page, "Control+z", false);
    await still();
  }
}
