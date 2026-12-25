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
