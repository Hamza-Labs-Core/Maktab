/**
 * What is on the canvas stays there until the next picture is ready. Every frame is looked at
 * while a file is opened, typed in, undone and shown in a window of another size.
 */
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { chromium, firefox, webkit, type Page } from "playwright";
import { buildKeyboardNavXlsx } from "./fixtures/generate-sparse.ts";
import { countPictures, neverEmpty, seenFrames, watchFrames } from "./frames.ts";
import { drawn, openApp, openSheet, serve, settled, XLSX_MIME } from "./jadawel-kit.ts";
import {
  at, fixture, nodeIs, open, openFile, overlay, rich, selectEnd, serve as serveNosos, setLang, twoPages,
} from "./nosos-kit.ts";
import { holdWorker } from "./scene-kit.ts";

const active = (page: Page) => page.locator("#jadawelWorkspace").getAttribute("data-sheet-active");

/** A place on the sheet, seen from the corner where the sheet starts. */
async function clickFromStart(page: Page, x: number, y: number): Promise<string> {
  const box = (await page.locator("#engineCanvas").boundingBox())!;
  const rtl = await page.locator("#jadawelWorkspace").getAttribute("data-sheet-rtl") === "true";
  const [left, top] = [rtl ? box.x + box.width - x : box.x + x, box.y + y];
  await page.mouse.click(left, top);
  return `clicked at ${left},${top} on ${JSON.stringify(box)}`;
}

/** The cell is chosen by the click, or the test says which one was instead. */
async function chosen(page: Page, cell: string, clicked: string) {
  try {
    await page.locator(`#jadawelWorkspace[data-sheet-active="${cell}"]`).waitFor();
  } catch (cause) {
    const now = JSON.stringify(await page.locator("#engineCanvas").boundingBox());
    throw new Error(`${await active(page)} is chosen, not ${cell}: ${clicked}, which is now ${now}`, { cause });
  }
}

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  for (const [lang, file, rtl, free] of [
    ["en", buildKeyboardNavXlsx(), "false", "E8"],
    // It has formulas, whose saved results are announced above the sheet until the first edit.
    ["ar", readFileSync(new URL("./fixtures/rtl-frozen.xlsx", import.meta.url)), "true", "B8"],
  ] as const) {
    test(`${name} a sheet is never blank and stays in its place: ${lang}`, async t => {
      const { origin } = await serve(t);
      const browser = await engine.launch();
      t.after(() => browser.close());
      const { page, errors } = await openApp(browser, origin, false, countPictures);
      await page.setViewportSize({ width: 1440, height: 900 });
      await setLang(page, lang);

      // Everything is looked at before the test fails, so its report is complete.
      const wrong: string[] = [];
      const look = async (what: string, wanted: { pictures?: number; still?: boolean } = {}) => {
        const seen = await seenFrames(page);
        t.diagnostic(`${name} ${lang} ${what}: ` + JSON.stringify({ ...seen, empty: seen.empty.length }));
        if (seen.frames < 2) wrong.push(`${what}: only ${seen.frames} frames`);
        if (seen.empty.length) wrong.push(`${what}: empty in ${seen.empty.length} of ${seen.frames} frames`);
        if (wanted.still && seen.boxes.length !== 1) wrong.push(`${what}: the sheet moved, ${seen.boxes.join(", ")}`);
        if (wanted.pictures && seen.pictures !== wanted.pictures) wrong.push(`${what}: ${seen.pictures} pictures`);
      };

      await watchFrames(page);
      await openSheet(page, "frames.xlsx", XLSX_MIME, file);
      await drawn(page);
      // The canvas used to get its second size, and to be empty again, a while after opening.
      await page.waitForTimeout(1000);
      await look("opening");
      assert.equal(await page.locator("#jadawelWorkspace").getAttribute("data-sheet-rtl"), rtl);

      const toFree = async () => {
        await page.locator("#sheetNameBox").fill(free);
        await page.locator("#sheetNameBox").press("Enter");
        await page.locator(`#jadawelWorkspace[data-sheet-active="${free}"]`).waitFor();
        await page.locator("#jadawelGrid").focus();
        // Also the picture that a move asks for.
        await page.waitForTimeout(300);
        await drawn(page);
      };
      await toFree();
      const [column, row] = [free.charCodeAt(0) - 65, Number(free.slice(1)) - 1];
      const cell = `#grid-cell-r${row}-c${column}`;
      const shows = (text: string) => page.waitForFunction(
        ([cell, text]) => (document.querySelector(cell)?.textContent ?? "") === text, [cell, text] as const);

      // The first edit and one after it. Each needs one picture, and nothing moves.
      for (const text of ["12", "34"]) {
        const before = await drawn(page);
        await watchFrames(page);
        await page.keyboard.type(text);
        await page.waitForTimeout(300);
        await page.keyboard.press("Enter");
        await shows(text);
        await drawn(page, before);
        // A picture too many would come now.
        await page.waitForTimeout(500);
        await look(`typing ${text}`, { pictures: 1, still: true });
        await toFree();
      }

      const before = await drawn(page);
      await watchFrames(page);
      await page.locator("#sheetUndoBtn").click();
      await shows("12");
      await drawn(page, before);
      // A picture too many would come now.
      await page.waitForTimeout(500);
      await look("Undo", { pictures: 1, still: true });

      // In a window of another size the old picture stays at the start corner, so what is
      // clicked before the new one is there is what was under the pointer.
      await toFree();
      await clickFromStart(page, 150, 120);
      await page.waitForFunction(
        old => document.querySelector("#jadawelWorkspace")?.getAttribute("data-sheet-active") !== old, free);
      const there = (await active(page))!;
      await watchFrames(page);
      for (const size of [{ width: 1100, height: 700 }, { width: 1440, height: 1000 }]) {
        await toFree();
        await page.setViewportSize(size);
        await chosen(page, there, await clickFromStart(page, 150, 120));
        await drawn(page);
      }
      // The same click before the page could see that the sheet is narrower, and wide again:
      // both happen in one go, so nothing is measured or drawn between them.
      for (const narrower of [340, 0]) {
        await toFree();
        const clicked = await page.locator("#engineCanvas").evaluate((el: HTMLCanvasElement, narrower) => {
          const before = el.getBoundingClientRect().width;
          el.style.width = narrower ? `${before - narrower}px` : "";
          const { left, right, top, width } = el.getBoundingClientRect();
          const rtl = document.querySelector("#jadawelWorkspace")!.getAttribute("data-sheet-rtl") === "true";
          const [clientX, clientY] = [rtl ? right - 150 : left + 150, top + 120];
          el.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, clientX, clientY }));
          return { before, width, clientX, clientY };
        }, narrower);
        assert.ok(Math.abs(clicked.before - clicked.width) > 300, `the sheet has another width: ${JSON.stringify(clicked)}`);
        await chosen(page, there, `clicked in one go with the new width, ${JSON.stringify(clicked)}`);
        await drawn(page);
      }
      await look("a window of another size");

      // The browser's zoom changes how many pixels the canvas has for each one on the page.
      // While the worker is slow, the old picture is as large on the page as it was, at the
      // corner where the sheet starts, and a click meets what is under the pointer.
      await toFree();
      const old = (await page.locator("#engineCanvas").boundingBox())!;
      const release = await holdWorker(page);
      await watchFrames(page);
      await page.evaluate(() => Object.defineProperty(window, "devicePixelRatio", { configurable: true, value: 1.25 }));
      const pixels = await page.locator("#engineCanvas").evaluate((el: HTMLCanvasElement) => el.width);
      await page.setViewportSize({ width: 1600, height: 1000 });
      await page.waitForFunction(old => document.querySelector<HTMLCanvasElement>("#engineCanvas")!.width > old * 1.25, pixels);
      const kept = await page.locator("#engineCanvas").evaluate((el: HTMLCanvasElement) => {
        const { data } = el.getContext("2d")!.getImageData(0, 20, el.width, 1);
        const coloured = Array.from({ length: el.width }, (_, x) => data[x * 4 + 3]! > 0);
        return { from: coloured.indexOf(true), to: coloured.lastIndexOf(true) + 1, width: el.width };
      });
      const clicked = await clickFromStart(page, 150, 120);
      await release();
      const wide = old.width * 1.25;
      const [from, to] = rtl === "true" ? [kept.width - wide, kept.width] : [0, wide];
      if (Math.abs(kept.from - from) > 2 || Math.abs(kept.to - to) > 2) {
        wrong.push(`the old picture at another zoom: ${JSON.stringify(kept)}, not ${from} to ${to}`);
      }
      await chosen(page, there, clicked);
      await drawn(page);
      await look("another zoom of the browser");
      await page.evaluate(() => Object.defineProperty(window, "devicePixelRatio", { configurable: true, value: 1 }));

      // On a phone too, the cell editor lies exactly on the formula bar.
      for (const width of [1440, 390]) {
        await page.setViewportSize({ width, height: 844 });
        await toFree();
        const box = (id: string) => page.locator(id).evaluate((el) => {
          const { left, top, right, bottom } = el.getBoundingClientRect();
          return [left, top, right, bottom].map(Math.round);
        });
        const sheet = await box("#engineCanvas");
        const bar = await box("#sheetFormulaInput");
        await page.keyboard.type("9");
        const editor = await box("#sheetInlineEditor");
        const off = editor.some((edge, i) => Math.abs(edge - bar[i]!) > 1);
        if (off) wrong.push(`${width}: the editor at ${editor}, the formula bar at ${bar}`);
        if (editor[0]! < 0 || editor[2]! > width) wrong.push(`${width}: the editor leaves the window, ${editor}`);
        const onTop = await page.evaluate(([l, t, r, b]) =>
          document.elementFromPoint((l! + r!) / 2, (t! + b!) / 2)?.id, editor);
        if (onTop !== "sheetInlineEditor") wrong.push(`${width}: ${onTop} lies on the editor`);
        const after = await box("#engineCanvas");
        if (String(after) !== String(sheet)) wrong.push(`${width}: typing moved the sheet, ${sheet} to ${after}`);
        await page.keyboard.press("Escape");
      }
      await page.setViewportSize({ width: 1440, height: 900 });

      if (lang === "en") {
        // A fill the worker refuses.
        await page.locator("#sheetNameBox").fill("J1");
        await page.locator("#sheetNameBox").press("Enter");
        await page.locator('#jadawelWorkspace[data-sheet-active="J1"]').waitFor();
        await page.locator("#jadawelGrid").focus();
        await settled(page);
        await watchFrames(page);
        await page.keyboard.press("Shift+ArrowDown");
        await page.keyboard.press("Control+d");
        await page.waitForFunction(() => /merged cells need to be the same size/.test(document.body.innerText));
        await settled(page);
        await page.waitForTimeout(300);
        await look("a refused fill");
      }

      // Another file: from its first picture on.
      await page.locator("#btnCloseDoc").click();
      await page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"] .btn-primary').click();
      await page.locator("#btnOpenTop:focus").waitFor();
      await watchFrames(page);
      await openSheet(page, "another.xlsx", XLSX_MIME, file);
      await drawn(page);
      await page.waitForTimeout(1000);
      await look("another file");

      // The first edit on a phone, where a notice can take several lines.
      await page.setViewportSize({ width: 390, height: 844 });
      await toFree();
      const cached = page.locator("#sheetCacheOnlyBanner");
      // Only a file with formulas has saved results, and only then is there a place for the notice.
      const announced = await cached.isVisible();
      if (announced !== (lang === "ar")) wrong.push(`390: the notice about saved results: ${announced}`);
      if (announced) {
        // The button is beside the text, not on a line of its own.
        const [text, button] = await Promise.all(["#sheetCacheOnlyBanner > span", "#sheetDismissCache"]
          .map((id) => page.locator(id).boundingBox()));
        if (button!.y >= text!.y + text!.height || button!.y + button!.height <= text!.y) {
          wrong.push(`390: the button at ${button!.y}, the text at ${text!.y}+${text!.height}`);
        }
      }
      const first = await drawn(page);
      await watchFrames(page);
      await page.keyboard.type("56");
      await page.waitForTimeout(300);
      await page.keyboard.press("Enter");
      await shows("56");
      await drawn(page, first);
      await page.waitForTimeout(500);
      await look("the first edit at 390", { pictures: 1, still: true });
      if (await cached.isVisible()) wrong.push("390: the notice about saved results is still there");
      // The Arabic file has a formula that cannot be calculated, and that notice takes the place.
      const incomplete = await page.locator("#sheetIncompleteBanner").isVisible();
      if (incomplete !== (lang === "ar")) wrong.push(`390: the notice about the calculation: ${incomplete}`);
      const places = await page.locator(".sheet-values-notice").count();
      if (places !== (lang === "ar" ? 1 : 0)) wrong.push(`390: ${places} places for a notice`);
      assert.deepEqual(wrong, []);
      assert.deepEqual(errors, []);
    });
  }

  test(`${name} a sheet is not blank while its worker starts again`, async t => {
    const { state, origin } = await serve(t);
    state.traps = [40];
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page } = await openApp(browser, origin, false, countPictures);
    await openSheet(page, "frames.xlsx", XLSX_MIME, buildKeyboardNavXlsx());
    await drawn(page);
    await watchFrames(page);
    const panel = page.locator("#enginePanel");
    for (let i = 0; i < 100 && await panel.getAttribute("data-engine-generation") === "1"; i += 1) {
      await page.locator(i % 2 ? "#sheetZoomOut" : "#sheetZoomIn").click();
      await page.waitForTimeout(60);
    }
    await page.locator('#enginePanel[data-engine-generation="2"][data-engine-status="ready"]').waitFor();
    await drawn(page);
    await neverEmpty(page, "a crash");
  });

  for (const lang of ["en", "ar"]) {
    test(`${name} a document is never blank: ${lang}`, async t => {
      const { origin } = await serveNosos(t);
      const browser = await engine.launch();
      t.after(() => browser.close());
      const { page } = await open(browser, origin);
      await page.setViewportSize({ width: 1440, height: 900 });
      await setLang(page, lang);
      await watchFrames(page);
      await openFile(page, fixture.docxFilename, twoPages());
      await rich(page);
      await overlay(page).focus();
      await at(page, 0, fixture.mixedLine);
      await selectEnd(page);
      await page.keyboard.type(" 12");
      await nodeIs(page, 0, fixture.mixedLine + " 12");
      for (const size of [{ width: 1100, height: 700 }, { width: 1440, height: 1000 }]) {
        await page.setViewportSize(size);
        await page.waitForTimeout(500);
      }
      await page.keyboard.press("ControlOrMeta+z");
      await page.waitForTimeout(500);
      await neverEmpty(page, "a document");
    });
  }
}
