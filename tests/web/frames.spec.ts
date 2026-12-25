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
import { drawn, openApp, openSheet, serve, XLSX_MIME } from "./jadawel-kit.ts";
import {
  at, fixture, nodeIs, open, openFile, overlay, rich, selectEnd, serve as serveNosos, setLang, twoPages,
} from "./nosos-kit.ts";

const active = (page: Page) => page.locator("#jadawelWorkspace").getAttribute("data-sheet-active");

/** A place on the sheet, seen from the corner where the sheet starts. */
async function clickFromStart(page: Page, x: number, y: number) {
  const box = (await page.locator("#engineCanvas").boundingBox())!;
  const rtl = await page.locator("#jadawelWorkspace").getAttribute("data-sheet-rtl") === "true";
  await page.mouse.click(rtl ? box.x + box.width - x : box.x + x, box.y + y);
}

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  for (const [lang, file, rtl, free] of [
    ["en", buildKeyboardNavXlsx(), "false", "E8"],
    // Its saved results are announced above the sheet until the first edit.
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
      await look("Undo", { still: true });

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
        await clickFromStart(page, 150, 120);
        await page.locator(`#jadawelWorkspace[data-sheet-active="${there}"]`).waitFor();
        await drawn(page);
      }
      await look("a window of another size");
      assert.deepEqual(wrong, []);
      assert.deepEqual(errors, []);
    });
  }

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
