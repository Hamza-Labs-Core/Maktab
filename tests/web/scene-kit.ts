import assert from "node:assert/strict";
import type { Page } from "playwright";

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

/** The name of each handle and the tooltip it points to, for both to be compared. */
export async function handleNames(page: Page, overlay: string) {
  return page.locator(overlay + " button").evaluateAll(buttons =>
    buttons.map(b => ({
      id: b.id,
      label: b.getAttribute("aria-label") ?? "",
      tip: document.getElementById(b.getAttribute("data-tip") ?? "")?.querySelector(".tip-text")?.textContent ?? null,
    })));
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
export async function holdWorker(page: Page): Promise<() => Promise<number>> {
  await page.evaluate(() => {
    const post = Worker.prototype.postMessage;
    const held: Array<() => void> = [];
    let last: Worker | undefined;
    Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
      last = this;
      held.push(() => (post as (...a: unknown[]) => void).apply(this, args));
    } as typeof post;
    // The worker breaks instead, with everything that was on its way to it.
    (window as unknown as { __break: () => number }).__break = () => {
      Worker.prototype.postMessage = post;
      last?.dispatchEvent(new Event("error", { cancelable: true }));
      return held.length;
    };
    (window as unknown as { __release: () => number }).__release = () => {
      Worker.prototype.postMessage = post;
      held.forEach(send => send());
      return held.length;
    };
  });
  return () => page.evaluate(() => (window as unknown as { __release: () => number }).__release());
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
 * of the selected item, and `remove` is the button that deletes it.
 */
export async function keysLeaveAReturnedTextAlone(
  page: Page,
  { list, box, at, remove, tooMuch }:
    { list: string; box: string; at: [string, string]; remove: string; tooMuch: (first: string) => string },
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
