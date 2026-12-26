/**
 * Shared pieces of the tests that type on the page of a document: nosos-typing, nosos-slow and
 * nosos-undo-touch. Also how the reading of a file is held back, for open-files.
 */

import { type TestContext } from "node:test";
import { type BrowserType, type Page } from "playwright";
import { docx, open, openFile, overlay, rich, serve, setLang, still } from "./nosos-kit.ts";

export const words = { en: "River", ar: "كتاب" };
export const other = { en: "word", ar: "كلمة" };
export type Lang = keyof typeof words;

/** Enough words for several lines. */
export const long = (word: string) => Array(60).fill(word).join(" ");

/**
 * What is read of a file from now on waits, after the first `free` reads. Gives how to wait
 * until something does, and how to let it go on.
 */
export async function holdReads(page: Page, free = 0) {
  await page.evaluate(free => {
    const read = Blob.prototype.arrayBuffer;
    const held: Array<() => void> = [];
    const state = window as unknown as { __reads: () => number; __read: () => void };
    state.__reads = () => held.length;
    state.__read = () => {
      Blob.prototype.arrayBuffer = read;
      held.forEach(go => go());
    };
    Blob.prototype.arrayBuffer = function (this: Blob) {
      if (free-- > 0) return read.call(this);
      return new Promise<void>(done => held.push(done)).then(() => read.call(this));
    };
  }, free);
  return {
    held: () => page.waitForFunction(() => (window as unknown as { __reads: () => number }).__reads() > 0),
    release: () => page.evaluate(() => (window as unknown as { __read: () => void }).__read()),
  };
}

/** Paste a text at the caret. */
export function pasteText(page: Page, text: string) {
  return page.evaluate(text => {
    const data = new DataTransfer();
    data.setData("text/plain", text);
    const paste = new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true });
    // Firefox takes no text with an event a page makes.
    if (paste.clipboardData?.getData("text/plain") !== text) {
      Object.defineProperty(paste, "clipboardData", { value: data });
    }
    document.activeElement!.dispatchEvent(paste);
  }, text);
}

export async function start(t: TestContext, engine: BrowserType, body: string | Buffer, lang: Lang = "en") {
  const { origin } = await serve(t);
  const browser = await engine.launch();
  t.after(() => browser.close());
  const { page } = await open(browser, origin);
  await setLang(page, lang);
  await openFile(page, "page.docx", typeof body === "string" ? docx(body) : body);
  await rich(page, { rev: "0" });
  await still(page);
  const canvas = (await page.locator("#engineCanvas").boundingBox())!;
  return { page, canvas };
}

/** Press the page and wait until the caret is there. */
export async function press(page: Page, x: number, y: number, options: Parameters<Page["mouse"]["click"]>[2] = {}) {
  await page.mouse.click(x, y, options);
  await page.locator('#caretOverlay:focus[aria-busy="false"]').waitFor();
}

export async function key(page: Page, name: string) {
  await page.keyboard.press(name);
  await page.locator('#caretOverlay[aria-busy="false"]').waitFor();
}

export const block = async (page: Page) => Number(await overlay(page).getAttribute("data-block"));

/** Drag over the page from one point to another. */
export async function drag(page: Page, from: [number, number], to: [number, number]) {
  await page.mouse.move(...from);
  await page.mouse.down();
  await page.mouse.move((from[0] + to[0]) / 2, (from[1] + to[1]) / 2);
  await page.mouse.move(...to);
  await page.mouse.up();
  await still(page);
}
