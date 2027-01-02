/**
 * S01-05 browser contract: Jadawel virtual grid, browser clocks (`performance.now()` +
 * local JS `Date`) and formula bar across Chromium, Firefox and WebKit.
 *
 * Verifies:
 * - Transfer gates (<= 750 KiB launcher, <= 4 MiB cold Jadawel worker + its fonts)
 * - Cache-first XLSX/CSV load without automatic formula execution
 * - Explicit recalculation distinguishing Calculated vs Cached vs Unsupported (`لم تكتمل إعادة الحساب`)
 * - RTL sheet visual arrows, formula bar LTR isolation vs Arabic IME single commit (`مَبْلَغ ١٢٣`)
 * - Arabic-Indic digits in numeric controls (`١٥٠%`, `B١٢`) without mutating quoted strings
 * - Protected sheet read-only enforcement and explicit CSV export with formula neutralization
 * - Sparse 500k-row workload with bounded accessible `role=grid` DOM
 * - Calendar `TODAY()` / `HIJRI.TODAY()` recalculation without native clock traps
 * - Both Bitmap and StraightRgba8 pixel paths
 * - Worker-crash recovery replaying acknowledged journaled edits and preserving state
 * - Zero external network requests and redacted structured telemetry
 */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { chromium, firefox, webkit, type Page } from "playwright";
import { dir, drawn, openApp, openSheet, pasteText, serve, settled, workerMemory, XLSX_MIME } from "./jadawel-kit.ts";
import { buildLargeXlsx } from "./fixtures/generate-large.ts";
import { buildRoomXlsx } from "./fixtures/generate-room.ts";
import { unzip } from "./nosos-kit.ts";
import { holdWorker } from "./scene-kit.ts";
import {
  buildBoldXlsx,
  buildKeyboardNavXlsx,
  buildMysteryXlsx,
  buildSparseWorkloadXlsx,
} from "./fixtures/generate-sparse.ts";
import {
  COLD_DOCUMENT_BUDGET_BYTES,
  LAUNCHER_BUDGET_BYTES,
  evaluateColdDocumentBudget,
  evaluateLauncherBudget,
  stagedDocument,
  stagedLauncher,
} from "./measure-transfer.ts";

const rtlFrozenXlsx = readFileSync(new URL("./fixtures/rtl-frozen.xlsx", import.meta.url));
const calendarXlsx = readFileSync(new URL("./fixtures/calendar.xlsx", import.meta.url));
const sparse500kXlsx = buildSparseWorkloadXlsx(500_000);
const keyboardNavXlsx = buildKeyboardNavXlsx();
const boldXlsx = buildBoldXlsx();

async function goTo(page: Page, addr: string) {
  await page.locator("#sheetNameBox").fill(addr);
  await page.locator("#sheetNameBox").press("Enter");
  await page.locator(`#jadawelWorkspace[data-sheet-active="${addr}"]`).waitFor();
  await page.locator("#jadawelGrid").focus();
}

/** Close the document. An edited one asks first, and its edits are discarded. */
async function closeDoc(page: Page, edited = false) {
  await page.locator("#btnCloseDoc").click();
  const prompt = page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"]');
  if (edited) {
    await prompt.waitFor();
    await prompt.locator(".btn-primary").click();
  }
  await page.locator("#btnOpenTop:focus").waitFor();
  assert.equal(await prompt.count(), 0);
}

async function setLang(page: Page, lang: string) {
  if ((await page.evaluate(() => document.documentElement.lang)) !== lang) {
    await page.locator('#langToggle[data-lang="' + lang + '"]').click();
  }
  await page.waitForFunction((l) => document.documentElement.lang === l, lang);
}

async function downloadClick(page: Page, selector: string): Promise<Buffer> {
  const [dl] = await Promise.all([page.waitForEvent("download"), page.locator(selector).click()]);
  const path = await dl.path();
  assert.ok(path, "expected downloaded file path");
  return readFileSync(path);
}

/** Widths of the columns A to D and heights of the rows 1 to 4 in a saved file. */
function savedSizes(file: Buffer) {
  const xml = unzip(file).get("xl/worksheets/sheet1.xml")!.toString();
  const value = (tag: string, name: string) => Number(tag.match(new RegExp(` ${name}="([^"]+)"`))?.[1] ?? 0);
  const [cols, rows] = ["col", "row"].map((name) => xml.match(new RegExp(`<${name} [^>]*>`, "g")) ?? []);
  const near = (size: number) => Math.round(size * 10) / 10;
  return {
    widths: [1, 2, 3, 4].map((at) =>
      near(value(cols!.find((tag) => value(tag, "min") <= at && at <= value(tag, "max")) ?? "", "width"))),
    heights: [1, 2, 3, 4].map((at) => near(value(rows!.find((tag) => value(tag, "r") === at) ?? "", "ht"))),
  };
}

function assertSheetTelemetryRedacted(log: string[]) {
  const joined = log.join("\n");
  assert.doesNotMatch(
    joined,
    /الميزانية|محمية|التقويم|مَبْلَغ|CUSTOM_UNSUPPORTED|ExternalBook|Row500k|NavSheet|rtl-frozen\.xlsx|calendar\.xlsx|sparse-500k\.xlsx|nav-keyboard\.xlsx/,
  );
  const telemetry = log.filter((line) => line.startsWith("{") && line.includes('"event"'));
  assert.ok(telemetry.length > 0, "expected structured telemetry lines");
  for (const line of telemetry) {
    assert.doesNotMatch(line, /RuntimeError|unreachable|\/assets\/|\.js:\d+/);
    for (const value of Object.values(JSON.parse(line))) {
      assert.ok(
        typeof value === "number" || (typeof value === "string" && value.length <= 64),
        line,
      );
    }
  }
}

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  test(
    name + " Jadawel: RTL grid, cache-first open, Arabic IME, formula bar, recalc, CSV safety & XLSX reopen",
    async (t) => {
      const { origin } = await serve(t);
      const browser = await engine.launch();
      t.after(() => browser.close());
      const { page, log, external, errors } = await openApp(browser, origin, false);

      // Transfer gates: <= 750 KiB launcher, <= 4 MiB cold Jadawel document.
      const launcherReport = evaluateLauncherBudget(stagedLauncher(dir));
      assert.ok(
        launcherReport.ok && launcherReport.totalBytes <= LAUNCHER_BUDGET_BYTES,
        launcherReport.violations.join(", "),
      );
      const jadawelCold = evaluateColdDocumentBudget([
        ...stagedLauncher(dir),
        ...stagedDocument(dir, "jadawel"),
      ]);
      assert.ok(
        jadawelCold.ok && jadawelCold.totalBytes <= COLD_DOCUMENT_BUDGET_BYTES,
        jadawelCold.violations.join(", "),
      );

      await openSheet(
        page,
        "rtl-frozen.xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        rtlFrozenXlsx,
      );

      // 1. Cache-first load: RTL sheet, A4 shows stale cached 999 without evaluation.
      await page.locator('#jadawelWorkspace[data-sheet-rtl="true"][data-sheet-cache-only="true"]').waitFor();
      await page.locator("#sheetCacheOnlyBanner").waitFor();
      await page.locator("#sheetDismissCache").click();
      assert.equal(await page.locator("#sheetCacheOnlyBanner").isVisible(), false);
      assert.equal(await page.evaluate(() => document.activeElement?.id), "jadawelGrid");
      await openSheet(page, "second.xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", rtlFrozenXlsx);
      await page.locator("#sheetCacheOnlyBanner").waitFor();
      assert.equal(await page.locator("#jadawelGrid").getAttribute("dir"), "rtl");
      assert.equal(await page.locator("#jadawelGrid").getAttribute("role"), "grid");
      assert.equal(await page.locator("#grid-cell-r3-c0").innerText(), "999");
      assert.equal(await page.locator("#grid-cell-r3-c0").getAttribute("data-cell-state"), "cached");

      // 2. Visual arrows in RTL: ArrowLeft moves A1 -> B1.
      await page.locator("#jadawelGrid").focus();
      await page.keyboard.press("ArrowLeft");
      await page.locator('#jadawelWorkspace[data-sheet-active="B1"]').waitFor();

      // 3. Arabic-Indic numeric controls: zoom "١٥٠%" -> 150, Name Box "A٤" -> A4.
      await page.locator("#sheetZoomInput").fill("١٥٠%");
      await page.locator("#sheetZoomInput").press("Enter");
      await page.locator('#jadawelWorkspace[data-sheet-zoom="150"]').waitFor();

      await page.locator("#sheetNameBox").fill("A٤");
      await page.locator("#sheetNameBox").press("Enter");
      await page.locator('#jadawelWorkspace[data-sheet-active="A4"]').waitFor();

      // Formula bar shows raw formula isolated LTR.
      assert.equal(await page.locator("#sheetFormulaInput").inputValue(), "=SUM(A1:A3)");
      assert.equal(await page.locator("#sheetFormulaInput").getAttribute("dir"), "ltr");

      // 4. Explicit Recalculate updates A4 to 60 (calculated), keeps A5=77 (unsupported) & shows incomplete banner.
      await page.locator("#sheetRecalcBtn").click();
      await page.locator('#jadawelWorkspace[data-sheet-cache-only="false"][data-sheet-incomplete="true"]').waitFor();
      assert.equal(await page.locator("#grid-cell-r3-c0").innerText(), "60");
      assert.equal(await page.locator("#grid-cell-r3-c0").getAttribute("data-cell-state"), "calculated");
      assert.equal(await page.locator("#grid-cell-r4-c0").innerText(), "77");
      assert.equal(await page.locator("#grid-cell-r4-c0").getAttribute("data-cell-state"), "unsupported");
      await page.locator("#sheetIncompleteBanner").waitFor();

      // Bilingual Arabic UI check: «شريط الصيغة» and «لم تكتمل إعادة الحساب».
      await setLang(page, "ar");
      assert.equal(
        await page.locator("#sheetFormulaInput").getAttribute("aria-label"),
        "شريط الصيغة",
      );
      assert.match(await page.locator("#sheetIncompleteBanner").innerText(), /لم تكتمل إعادة الحساب/);
      await setLang(page, "en");

      // 5. Arabic IME composition in formula bar commits once after compositionend and keeps Arabic-Indic digits.
      await page.locator("#sheetGridMode").click();
      await page.locator("#grid-cell-r1-c1").click();
      await page.locator('#jadawelWorkspace[data-sheet-active="B2"]').waitFor();
      const formulaInput = page.locator("#sheetFormulaInput");
      await formulaInput.focus();
      await formulaInput.evaluate((el: HTMLInputElement) => {
        el.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
        el.value = "مَبْلَغ ١٢٣٤";
        el.dispatchEvent(new InputEvent("input", { bubbles: true, isComposing: true }));
        el.dispatchEvent(
          new CompositionEvent("compositionend", { bubbles: true, data: "مَبْلَغ ١٢٣٤" }),
        );
        el.dispatchEvent(new InputEvent("input", { bubbles: true }));
      });
      assert.equal(await formulaInput.getAttribute("dir"), "rtl");
      await formulaInput.press("Enter");
      await page.waitForFunction(
        () => document.querySelector("#grid-cell-r1-c1")?.textContent === "مَبْلَغ ١٢٣٤",
      );

      // 6. Undo / Redo restores and reapplies the edit.
      await page.locator("#sheetUndoBtn").click();
      await page.waitForFunction(
        () => document.querySelector("#grid-cell-r1-c1")?.textContent === "مَبْلَغ ١٢٣",
      );
      await page.locator("#sheetRedoBtn").click();
      await page.waitForFunction(
        () => document.querySelector("#grid-cell-r1-c1")?.textContent === "مَبْلَغ ١٢٣٤",
      );

      // 7. Protected tab is read-only and explicit CSV export neutralizes `=CMD`.
      await page.locator('#sheetTabs [data-sheet-tab="2"]').click();
      await page.locator('#jadawelWorkspace[data-sheet-protected="true"][data-sheet-editable="false"]').waitFor();
      await page.locator("#sheetProtectedBanner").waitFor();
      assert.ok(await page.locator("#sheetTableBtn").isDisabled());
      await page.locator("#sheetExportCsv").click();
      await page.locator("#sheetCsvConfirmDialog").waitFor();
      const csvBuf = await downloadClick(page, "#sheetCsvConfirmBtn");
      const csvText = csvBuf.toString("utf8").replace(/^\uFEFF/, "");
      assert.ok(csvText.startsWith("'=CMD"), "expected neutralized formula in CSV: " + csvText);

      // 8. Export edited XLSX and reopen in fresh session.
      await page.locator('#sheetTabs [data-sheet-tab="1"]').click();
      const savedXlsx = await downloadClick(page, "#btnSaveTop");
      assert.equal(savedXlsx.subarray(0, 2).toString("latin1"), "PK");
      // A download is not proof the file was kept: closing still asks.
      await closeDoc(page, true);

      await openSheet(
        page,
        "reopened.xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        savedXlsx,
      );
      await page.waitForFunction(
        () => document.querySelector("#grid-cell-r1-c1")?.textContent === "مَبْلَغ ١٢٣٤",
      );
      await closeDoc(page);

      // 9. Open CSV file directly.
      const csvInput = Buffer.from("Item,Amount\nWidget,42\n", "utf8");
      await openSheet(page, "data.csv", "text/csv", csvInput);
      await page.waitForFunction(
        () => document.querySelector("#grid-cell-r1-c1")?.textContent === "42",
      );

      assert.deepEqual(errors, []);
      assert.deepEqual(external, []);
      assertSheetTelemetryRedacted(log);
    },
  );

  test(
    name + " Jadawel: sparse 500k bounded DOM, calendar clocks, StraightRgba8 path & worker recovery",
    async (t) => {
      const { state, origin } = await serve(t);
      const browser = await engine.launch();
      t.after(() => browser.close());
      // Exercise StraightRgba8 fallback path by disabling OffscreenCanvas.
      const { page, log, external, errors } = await openApp(browser, origin, true);

      // 1. Sparse 500k workload: bounded DOM independent of 500k rows; active cell stays mounted.
      await openSheet(
        page,
        "sparse-500k.xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        sparse500kXlsx,
      );
      assert.equal(await page.locator("#enginePanel").getAttribute("data-engine-mode"), "straight_rgba8");
      const domCells = await page.locator("#jadawelGrid .sheet-a11y-cell").count();
      assert.ok(domCells > 0 && domCells <= 1024, "expected bounded DOM cells, got " + domCells);
      await page.locator("#sheetNameBox").fill("A500000");
      await page.locator("#sheetNameBox").press("Enter");
      await page.locator('#jadawelWorkspace[data-sheet-active="A500000"]').waitFor();
      assert.equal(await page.locator("#grid-cell-r499999-c0").innerText(), "Row500k");
      await closeDoc(page);

      // 2. Calendar fixture: cache-first load, then browser-clock recalculation of TODAY() & HIJRI.TODAY().
      await openSheet(
        page,
        "calendar.xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        calendarXlsx,
      );
      assert.equal(await page.locator("#grid-cell-r0-c0").innerText(), "11111");
      await page.locator("#sheetRecalcBtn").click();
      await page.locator('#jadawelWorkspace[data-sheet-cache-only="false"]').waitFor();
      const todayVal = await page.locator("#grid-cell-r0-c0").innerText();
      const hijriVal = await page.locator("#grid-cell-r1-c0").innerText();
      assert.notEqual(todayVal, "11111");
      assert.equal(todayVal, hijriVal, "TODAY() and HIJRI.TODAY() should agree on serial date");
      await closeDoc(page, true);

      // 3. Whole-sheet Ctrl+Arrow / Ctrl+Shift+Arrow / End+Arrow, merged-cell arrows, and leading `'` round-trip.
      await openSheet(
        page,
        "nav-keyboard.xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        keyboardNavXlsx,
      );
      // Verify A50 is beyond the initially projected viewport, then Ctrl+Down reaches A50.
      assert.equal(await page.locator("#grid-cell-r49-c0").count(), 0);
      await page.locator("#jadawelGrid").focus();
      await page.keyboard.press("Control+ArrowDown");
      await page.locator('#jadawelWorkspace[data-sheet-active="A50"]').waitFor();
      assert.equal(await page.locator("#grid-cell-r49-c0").innerText(), "50");

      // Ctrl+Shift+ArrowUp extends selection from A50 back up to A1 over the whole sheet.
      await page.keyboard.press("Control+Shift+ArrowUp");
      await page.locator('#grid-cell-r0-c0[aria-selected="true"]').waitFor();
      assert.equal(await page.locator("#grid-cell-r1-c0").getAttribute("aria-selected"), "true");

      // End then ArrowDown from A1 also jumps past the viewport to A50.
      await page.locator("#sheetNameBox").fill("A1");
      await page.locator("#sheetNameBox").press("Enter");
      await page.locator('#jadawelWorkspace[data-sheet-active="A1"]').waitFor();
      await page.locator("#jadawelGrid").focus();
      await page.keyboard.press("End");
      await page.keyboard.press("ArrowDown");
      await page.locator('#jadawelWorkspace[data-sheet-active="A50"]').waitFor();

      // Keys pressed straight after Ctrl+Arrow belong to the cell it lands on.
      await goTo(page, "A1");
      for (const key of ["Control+ArrowDown", "5", "1", "2", "Enter"]) await page.keyboard.press(key);
      await page.waitForFunction(
        () => document.querySelector("#grid-cell-r49-c0")?.textContent === "512",
      );
      await page.locator('#jadawelWorkspace[data-sheet-active="A51"]').waitFor();
      await goTo(page, "A1");
      assert.equal(await page.locator("#sheetFormulaInput").inputValue(), "1");

      // Digits typed with the keyboard stay in the sheet: 1 to 5 also start apps elsewhere.
      await page.locator("#sheetFormulaInput").focus();
      await page.keyboard.type("2345");
      await page.keyboard.press("Escape");
      assert.equal(await page.locator("#sheetFormulaInput").inputValue(), "1");
      await page.locator("#sheetNameBox").fill("");
      await page.locator("#sheetNameBox").focus();
      await page.keyboard.type("B12");
      await page.keyboard.press("Enter");
      await page.locator('#jadawelWorkspace[data-sheet-active="B12"]').waitFor();

      // Shift+ArrowDown takes in whole merged rows, so Ctrl+D fills G1:H1 into G2:H2.
      await goTo(page, "G1");
      await page.keyboard.press("Shift+ArrowDown");
      await page.keyboard.press("Control+d");
      await page.waitForFunction(
        () => document.querySelector("#grid-cell-r1-c6")?.textContent === "FillHead",
      );

      // Merges of different sizes refuse the fill, and the message says why.
      await goTo(page, "J1");
      await page.keyboard.press("Shift+ArrowDown");
      await page.keyboard.press("Control+d");
      await page.waitForFunction(() =>
        /merged cells need to be the same size|الخلايا المدمجة بالحجم نفسه/.test(document.body.innerText),
      );

      // Merged-cell arrows on vertical merge C2:C4: ArrowUp from C5 enters anchor C2 (not C4),
      // ArrowDown leaves to C5 (not skipping C5:C6), and editing writes the anchor and advances to C5.
      await page.locator("#sheetNameBox").fill("C5");
      await page.locator("#sheetNameBox").press("Enter");
      await page.locator('#jadawelWorkspace[data-sheet-active="C5"]').waitFor();
      await page.locator("#jadawelGrid").focus();
      await page.keyboard.press("ArrowUp");
      await page.locator('#jadawelWorkspace[data-sheet-active="C2"]').waitFor();
      assert.equal(await page.locator("#sheetFormulaInput").inputValue(), "MergeHead");
      await page.keyboard.press("ArrowDown");
      await page.locator('#jadawelWorkspace[data-sheet-active="C5"]').waitFor();
      await page.keyboard.press("ArrowUp");
      await page.locator('#jadawelWorkspace[data-sheet-active="C2"]').waitFor();
      await page.locator("#sheetFormulaInput").fill("AnchorEdited");
      await page.locator("#sheetFormulaInput").press("Enter");
      await page.locator('#jadawelWorkspace[data-sheet-active="C5"]').waitFor();
      await page.waitForFunction(
        () => document.querySelector("#grid-cell-r1-c2")?.textContent === "AnchorEdited",
      );

      // Leading `'` round-trips `'00123`, `'TRUE`, and `'1/1/2026` through formula-bar edit & Enter.
      for (const [addr, cellId, raw, display, editKey, editedRaw, editedDisplay] of [
        ["E1", "#grid-cell-r0-c4", "'00123", "00123", "0", "'001230", "001230"],
        ["E2", "#grid-cell-r1-c4", "'TRUE", "TRUE", "!", "'TRUE!", "TRUE!"],
        ["E3", "#grid-cell-r2-c4", "'1/1/2026", "1/1/2026", "7", "'1/1/2027", "1/1/2027"],
      ] as const) {
        await page.locator("#sheetNameBox").fill(addr);
        await page.locator("#sheetNameBox").press("Enter");
        await page.locator(`#jadawelWorkspace[data-sheet-active="${addr}"]`).waitFor();
        await page.locator("#sheetFormulaInput").fill(raw);
        await page.locator("#sheetFormulaInput").press("Enter");
        await page.waitForFunction(
          ([sel, expected]) => document.querySelector(sel)?.textContent === expected,
          [cellId, display] as const,
        );
        // Re-select and verify the formula bar restores the leading `'`.
        await page.locator("#sheetNameBox").fill(addr);
        await page.locator("#sheetNameBox").press("Enter");
        await page.locator(`#jadawelWorkspace[data-sheet-active="${addr}"]`).waitFor();
        assert.equal(await page.locator("#sheetFormulaInput").inputValue(), raw);
        // Re-edit the hydrated value in place (keeping the restored `'`) and commit with Enter.
        const formulaInput = page.locator("#sheetFormulaInput");
        await formulaInput.focus();
        await formulaInput.press("End");
        if (addr === "E3") await formulaInput.press("Backspace");
        await formulaInput.type(editKey);
        await formulaInput.press("Enter");
        await page.waitForFunction(
          ([sel, expected]) => document.querySelector(sel)?.textContent === expected,
          [cellId, editedDisplay] as const,
        );
        await page.locator("#sheetNameBox").fill(addr);
        await page.locator("#sheetNameBox").press("Enter");
        await page.locator(`#jadawelWorkspace[data-sheet-active="${addr}"]`).waitFor();
        assert.equal(await page.locator(cellId).innerText(), editedDisplay);
        assert.equal(await page.locator("#sheetFormulaInput").inputValue(), editedRaw);
      }
      await closeDoc(page, true);

      // 3. Worker-crash recovery: fresh context so the immutable-cached worker from steps 1-2
      // does not bypass the injected trap; verify auto-recovery to generation 2 replays edit.
      assert.deepEqual(errors, []);
      assert.deepEqual(external, []);
      assertSheetTelemetryRedacted(log);

      // Trap after message 15 so open (~8 msgs) + click (~2 msgs) + edit commit & ack (~3 msgs)
      // complete on generation 1 before the zoom loop triggers the trap and generation 2 replay.
      state.traps = [15];
      const crash = await openApp(browser, origin, true);
      await openSheet(
        crash.page,
        "calendar.xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        calendarXlsx,
      );
      await crash.page.locator("#sheetGridMode").click();
      await crash.page.locator("#grid-cell-r0-c1").click();
      await crash.page.locator('#jadawelWorkspace[data-sheet-active="B1"]').waitFor();
      await settled(crash.page);
      await crash.page.locator("#sheetFormulaInput").fill("بعد التعديل");
      await crash.page.locator("#sheetFormulaInput").press("Enter");
      await crash.page.waitForFunction(
        () => document.querySelector("#grid-cell-r0-c1")?.textContent === "بعد التعديل",
      );
      // Return to the canvas to verify visible recovery as well as semantic replay.
      await crash.page.locator("#sheetGridMode").click();
      // Trigger additional viewport messages until the injected trap fires and generation 2 recovers.
      for (let i = 0; i < 12; i++) {
        if ((await crash.page.locator("#enginePanel").getAttribute("data-engine-generation")) === "2") break;
        await crash.page.locator("#sheetZoomIn").click();
        await crash.page.waitForTimeout(100);
      }
      await crash.page.locator('#enginePanel[data-engine-generation="2"][data-engine-status="ready"]').waitFor();
      await crash.page.waitForFunction(
        () => document.querySelector("#grid-cell-r0-c1")?.textContent === "بعد التعديل",
      );
      assert.match(crash.log.join("\n"), /worker\.trap/);
      assert.match(crash.log.join("\n"), /worker\.replay/);

      assert.deepEqual(crash.errors, []);
      assert.deepEqual(crash.external, []);
      assertSheetTelemetryRedacted(crash.log);
    },
  );
}

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  test(
    name + " Jadawel: plain keys stay in the sheet, unsaved work asks, refusals stay on screen",
    async (t) => {
      const { origin } = await serve(t);
      const browser = await engine.launch();
      t.after(() => browser.close());
      const { page, errors, external } = await openApp(browser, origin, false);
      await openSheet(page, "nav-keyboard.xlsx", XLSX_MIME, keyboardNavXlsx);
      const filename = await page.locator("#docFilename").innerText();

      // Digits typed on the grid go into the cell, also as its first key.
      await page.locator("#jadawelGrid").focus();
      await page.keyboard.type("3");
      await page.keyboard.press("Enter");
      await page.waitForFunction(() => document.querySelector("#grid-cell-r0-c0")?.textContent === "3");
      // With nothing focused a digit still does not start another app while a file is open,
      // and the tiles no longer offer the keys.
      await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
      for (const digit of ["1", "2", "3", "4", "5"]) await page.keyboard.press(digit);
      await page.waitForTimeout(300);
      assert.equal(await page.locator("#docFilename").innerText(), filename);
      await page.locator("#jadawelWorkspace").waitFor();
      assert.equal(await page.locator('[data-app="nosos"]').getAttribute("aria-keyshortcuts"), null);
      assert.equal(await page.locator('[data-app="nosos"] .app-key').isVisible(), false);

      // Another app, for an edited sheet, asks first. Staying keeps the sheet as it was.
      await page.locator("#commandField").click();
      await page.getByRole("option", { name: /Nosos|نصوص/ }).click();
      await page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"]').waitFor();
      // A slow frame after staying: the user is already in the Name Box when the focus
      // would come back. It stays there, and Enter goes to the cell, not to the app tile.
      await page.evaluate(() => {
        const raf = window.requestAnimationFrame.bind(window);
        const until = performance.now() + 1500;
        window.requestAnimationFrame = (cb: FrameRequestCallback) =>
          raf((at) => {
            if (performance.now() < until) setTimeout(() => cb(performance.now()), 400);
            else cb(at);
          });
      });
      await page.locator("#btnStay").click();
      assert.equal(await page.locator("#docFilename").innerText(), filename);
      assert.equal(await page.locator("#grid-cell-r0-c0").innerText(), "3");

      // A cell still being typed asks too, and its text is still there after staying.
      await goTo(page, "B2");
      await page.keyboard.type("draft");
      await page.locator("#btnCloseDoc").click();
      await page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"]').waitFor();
      await page.locator("#btnStay").click();
      assert.equal(await page.locator("#sheetInlineEditor").inputValue(), "draft");
      await page.locator("#sheetInlineEditor").press("Escape");

      // A refused fill says why, and the message stays: no general message replaces it.
      await goTo(page, "J1");
      await page.keyboard.press("Shift+ArrowDown");
      await page.keyboard.press("Control+d");
      const why = /merged cells need to be the same size/;
      await page.waitForFunction((source) => new RegExp(source).test(document.body.innerText), why.source);
      await page.waitForTimeout(1500);
      const shown = await page.evaluate(() => document.body.innerText);
      assert.match(shown, why);
      assert.doesNotMatch(shown, /That change couldn't be made/);

      // Save waits for what was typed before it: the file has the last entry.
      await goTo(page, "A3");
      await page.keyboard.type("saved last");
      const [download] = await Promise.all([
        page.waitForEvent("download"),
        page.locator("#btnSaveTop").click(),
      ]);
      const saved = readFileSync((await download.path())!);
      await closeDoc(page, true);
      await openSheet(page, "saved.xlsx", XLSX_MIME, saved);
      await page.waitForFunction(() => document.querySelector("#grid-cell-r2-c0")?.textContent === "saved last");
      assert.equal(await page.locator("#grid-cell-r0-c0").innerText(), "3");

      // Typing shows in the cell itself, and a click elsewhere keeps it, without Enter.
      await goTo(page, "A4");
      await page.keyboard.type("clicked away");
      await page.locator("#sheetInlineEditorWrap.open").waitFor();
      assert.equal(await page.locator("#sheetInlineEditor").inputValue(), "clicked away");
      await page.locator("#engineCanvas").click({ position: { x: 420, y: 240 } });
      await page.waitForFunction(() => document.querySelector("#grid-cell-r3-c0")?.textContent === "clicked away");

      // P2-4: Grid never traps keyboard focus (Tab/Shift+Tab at A1, Escape exit, sheet tab arrows).
      await goTo(page, "A1");
      await page.keyboard.press("Tab");
      await page.locator('#jadawelWorkspace[data-sheet-active="B1"]').waitFor();
      await page.keyboard.press("Shift+Tab");
      await page.locator('#jadawelWorkspace[data-sheet-active="A1"]').waitFor();
      await page.keyboard.press("Shift+Tab");
      assert.notEqual(await page.evaluate(() => document.activeElement?.id), "jadawelGrid");

      await page.locator("#jadawelGrid").focus();
      await page.keyboard.press("Escape");
      await page.locator('#sheetTabs .sheet-tab[aria-selected="true"]:focus').waitFor();
      await page.keyboard.press("Enter");
      await page.locator("#jadawelGrid:focus").waitFor();

      // P2-3: Synchronous >192 KiB entry refusal reconciles pending state so Export never hangs.
      // Fill the formula bar directly (Firefox strips clipboardData on synthetic ClipboardEvent).
      await goTo(page, "B3");
      await settled(page);
      await page.locator("#sheetFormulaInput").fill("x".repeat(200_000));
      await page.locator("#btnSaveTop").click();
      await page.locator("#sheetRefusedBanner").waitFor();
      await settled(page);
      await page.locator("#sheetDismissRefused").click();
      const [recoveredExport] = await Promise.all([
        page.waitForEvent("download"),
        page.locator("#btnSaveTop").click(),
      ]);
      assert.ok(readFileSync((await recoveredExport.path())!).length > 0);

      // P2-6: Resizing the viewport and toggling theme synchronize sheet canvas geometry cleanly.
      await page.setViewportSize({ width: 960, height: 720 });
      await page.waitForFunction(() => {
        const c = document.querySelector("#engineCanvas") as HTMLCanvasElement | null;
        if (!c) return false;
        const rect = c.getBoundingClientRect();
        return rect.width >= 64 && Math.abs(c.width - Math.round(rect.width * devicePixelRatio)) <= 2;
      });
      await settled(page);
      await page.locator("#themeToggle").click();
      await settled(page);
      await page.locator("#themeToggle").click();
      await settled(page);
      await page.setViewportSize({ width: 1440, height: 1100 });
      await settled(page);

      // P2-4 multi-sheet tablist keyboard navigation (ArrowRight + Enter returns to grid).
      // The entry in A4 is an edit, so closing asks.
      await closeDoc(page, true);
      await openSheet(page, "rtl-frozen.xlsx", XLSX_MIME, rtlFrozenXlsx);
      await page.locator("#jadawelGrid").focus();
      await page.keyboard.press("Escape");
      await page.locator('#sheetTabs .sheet-tab[data-sheet-tab="1"][aria-selected="true"]:focus').waitFor();
      await page.keyboard.press("ArrowRight");
      await page.locator('#sheetTabs .sheet-tab[data-sheet-tab="2"][aria-selected="true"]:focus').waitFor();
      await page.keyboard.press("Enter");
      await page.locator("#jadawelGrid:focus").waitFor();
      // P2-4: Exiting the grid while on worksheet 2 must focus worksheet 2 (not worksheet 1)
      // and pressing Enter must keep worksheet 2 active.
      await page.keyboard.press("Escape");
      await page.locator('#sheetTabs .sheet-tab[data-sheet-tab="2"][aria-selected="true"]:focus').waitFor();
      await page.keyboard.press("Enter");
      await page.locator("#jadawelGrid:focus").waitFor();
      await page.locator('#sheetTabs .sheet-tab[data-sheet-tab="2"][aria-selected="true"]').waitFor();
      await closeDoc(page);

      assert.deepEqual(errors, []);
      assert.deepEqual(external, []);
    },
  );

  test(name + " Jadawel: bold text has more ink than regular text, in Latin and Arabic", async (t) => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin, false);
    await openSheet(page, "bold.xlsx", XLSX_MIME, boldXlsx);
    // The sheets differ only in the text of one cell, so the rest of the picture cancels out.
    const inkOf = (isEmpty: boolean) =>
      page.evaluate((isEmpty) => {
        const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
        const { data } = canvas.getContext("2d")!.getImageData(0, 0, canvas.width, canvas.height);
        const kept = window as unknown as { emptySheet: Uint8ClampedArray };
        if (isEmpty) kept.emptySheet = data;
        if (data.length !== kept.emptySheet.length) throw Error("The picture has another size");
        let sum = 0;
        for (let p = 1; p < data.length; p += 4) sum += Math.abs(data[p]! - kept.emptySheet[p]!) / 255;
        return sum;
      }, isEmpty);
    await settled(page);
    await page.waitForTimeout(300);
    const ink = [await inkOf(true)];
    for (let sheet = 2; sheet <= 5; sheet += 1) {
      const tab = `#sheetTabs .sheet-tab[data-sheet-tab="${sheet}"]`;
      await page.locator(tab).click();
      await page.locator(tab + '[aria-selected="true"]').waitFor();
      await settled(page);
      // The picture can come a little after the cells. It is there once it changed and stays.
      let [before, now] = [ink.at(-1)!, await inkOf(false)];
      for (let tries = 0; tries < 40 && (now === ink.at(-1) || now !== before); tries += 1) {
        await page.waitForTimeout(100);
        [before, now] = [now, await inkOf(false)];
      }
      ink.push(now);
    }
    const [, latin, latinBold, arabic, arabicBold] = ink as [number, number, number, number, number];
    assert.ok(latin > 100 && arabic > 100, "both texts are drawn: " + ink);
    assert.ok(latinBold > latin * 1.12, "bold Latin has more ink: " + ink);
    assert.ok(arabicBold > arabic * 1.12, "bold Arabic has more ink: " + ink);
    assert.deepEqual(errors, []);
  });

  test(name + " Jadawel: files that unpack to very much leave the page alive", async (t) => {
    const MIB = 1024 * 1024;
    const { state, origin } = await serve(t);
    state.memory = true;
    const browser = await engine.launch();
    t.after(() => browser.close());
    // The frame of a picture that is not drawn says why, in the language of the page.
    const pixels = (page: Page) =>
      page.evaluate(() => (document.querySelector("#engineCanvas") as HTMLCanvasElement).toDataURL());
    for (const [what, large, inFrame] of [
      ["within the 128 MiB of before", { pictures: 2, side: 2800, level: 0, sheets: 2, filling: 30 * MIB }, null],
      ["close to the 256 MiB of now", { pictures: 4, side: 2800, level: 0, sheets: 4, filling: 30 * MIB }, null],
      ["the largest picture that is drawn", { pictures: 1, side: 4000, level: 1, sheets: 1, filling: 0 }, false],
      ["a picture with more pixels than the web draws", { pictures: 1, side: 8000, level: 1, sheets: 1, filling: 0 }, true],
    ] as const) {
      const { file, unpacked } = buildLargeXlsx(large);
      const { context, page, errors } = await openApp(browser, origin);
      await openSheet(page, "large.xlsx", XLSX_MIME, file);
      await settled(page);
      const memory = await workerMemory(page);
      t.diagnostic(
        `${what}: file ${(file.length / MIB).toFixed(1)} MiB, unpacked ${(unpacked / MIB).toFixed(1)} MiB, ` +
          `worker ${(memory / MIB).toFixed(1)} MiB`,
      );
      // The worker has no limit of its own below the 4 GiB of WebAssembly.
      assert.ok(memory < 1024 * MIB, `${what}: the worker took ${memory} bytes`);
      await goTo(page, "A2");
      await page.keyboard.type("7");
      await page.keyboard.press("Enter");
      await settled(page);
      assert.equal(await page.locator("#grid-cell-r1-c0").innerText(), "7");
      if (inFrame !== null) {
        // The worker answers with the cells first and with the picture after them.
        const frames = await drawn(page);
        const english = await pixels(page);
        await setLang(page, "ar");
        await drawn(page, frames);
        const arabic = await pixels(page);
        assert.equal(arabic !== english, inFrame, `${what}: the text in the frame`);
      }
      assert.deepEqual(errors, []);
      await context.close();
    }
  });

  test(name + " Jadawel: an entry in the formula bar is taken before the sheet has answered the move", async (t) => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    await openSheet(page, "room.xlsx", XLSX_MIME, buildRoomXlsx());
    await settled(page);
    // All in one task of the page, so no answer of the worker comes in between.
    const enter = (address: string, text: string, then: string[] = []) => page.evaluate(([address, text, then]) => {
      const field = (id: string) => document.getElementById(id) as HTMLInputElement;
      const type = (input: HTMLInputElement, value: string) => {
        input.focus();
        input.value = value;
        input.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertText", data: value }));
      };
      type(field("sheetNameBox"), address);
      field("sheetNameBox").form!.requestSubmit();
      type(field("sheetFormulaInput"), text);
      field("sheetFormulaInput").dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
      for (const next of then) {
        if (next === "undo") {
          document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "z", ctrlKey: true, bubbles: true, cancelable: true }));
        } else if (next === "save") {
          document.getElementById("btnSaveTop")!.click();
        } else {
          type(field("sheetNameBox"), "B2");
        }
      }
    }, [address, text, then] as const);
    const cell = (id: string, text: string) =>
      page.waitForFunction(([id, text]) => document.getElementById(id)?.textContent === text, [id, text] as const);

    // Empty cells: the entry is made, also in the cell that is active already.
    await enter("A1", "one");
    await cell("grid-cell-r0-c0", "one");
    await settled(page);
    await enter("D3", "two");
    await cell("grid-cell-r2-c3", "two");
    await settled(page);
    assert.equal(await page.locator("#jadawelWorkspace").getAttribute("data-sheet-active"), "D4");

    // A cell that holds something: the whole text is shown first, and Enter enters it.
    await enter("A1", "more");
    await page.waitForFunction(() => {
      const bar = document.activeElement as HTMLInputElement;
      return bar.id === "sheetFormulaInput" && bar.value === "onemore";
    });
    assert.equal(await page.locator("#grid-cell-r0-c0").innerText(), "one");
    await page.keyboard.press("Enter");
    await cell("grid-cell-r0-c0", "onemore");
    await settled(page);

    // Undo and Save right after such an Enter: the entry is set aside and the user is told.
    // Undo does not take back the edit before it, and nothing is saved without the entry.
    const downloads: string[] = [];
    page.on("download", (download) => downloads.push(download.suggestedFilename()));
    await enter("A1", "!", ["undo", "save"]);
    await page.locator("#sheetRefusedText").filter({ hasText: "onemore!" }).waitFor();
    const notSaved = page.locator("#sheetNotSavedBanner");
    await notSaved.filter({ hasText: /Not saved, because the entry in .?A1/ }).waitFor();
    await page.waitForFunction(() => /Undo was not carried out/.test(document.body.innerText));
    const banner = await page.locator("#sheetRefusedBanner").innerText();
    assert.match(banner, /already holds something: ?A1 · Room · onemore!/);
    await settled(page);
    await page.waitForTimeout(300);
    assert.equal(await page.locator("#grid-cell-r0-c0").innerText(), "onemore");
    assert.equal(await page.locator("#grid-cell-r2-c3").innerText(), "two");
    assert.deepEqual(downloads, []);

    // The user goes on in the name box while the answer is on its way, and stays there.
    await enter("A1", "?", ["name"]);
    await page.locator("#sheetRefusedCount").filter({ hasText: "2" }).waitFor();
    await settled(page);
    assert.equal(await page.evaluate(() => document.activeElement?.id), "sheetNameBox");
    assert.equal(await page.locator("#sheetNameBox").inputValue(), "B2");
    await page.keyboard.press("Enter");
    await page.locator('#jadawelWorkspace[data-sheet-active="B2"]').waitFor();
    assert.equal(await page.locator("#grid-cell-r0-c0").innerText(), "onemore");
    // What happened since has not hidden that nothing was saved.
    assert.ok(await notSaved.isVisible());
    // A save now asks first and names the cell. Esc saves nothing.
    const question = page.locator("#sheetLeaveOutDialog");
    await page.locator("#btnSaveTop").click();
    await page.locator("#sheetLeaveOutCancel:focus").waitFor();
    assert.match(await question.innerText(), /What you typed in these cells is not in the sheet.*A1/);
    await page.keyboard.press("Escape");
    await question.waitFor({ state: "detached" });
    await page.waitForTimeout(300);
    assert.deepEqual(downloads, []);
    assert.ok(await notSaved.isVisible());
    await page.locator("#btnSaveTop").click();
    const [saved] = await Promise.all([
      page.waitForEvent("download"),
      page.locator("#sheetLeaveOutConfirm").click(),
    ]);
    assert.ok(readFileSync((await saved.path())!).length > 0);
    await question.waitFor({ state: "detached" });
    await notSaved.waitFor({ state: "detached" });
    // Both entries are kept, the older one first.
    await page.locator("#sheetDismissRefused").click();
    await page.locator("#sheetRefusedText").filter({ hasText: "onemore?" }).waitFor();
    assert.equal(await page.locator("#sheetRefusedCount").innerText(), "");

    // The save has to wait and the user goes on in the name box: the question opens, is read
    // out, and leaves the focus there. Enter goes to the cell and answers nothing.
    const focus = () => page.evaluate(() => document.activeElement?.id);
    const cancelHasFocus = page.locator("#sheetLeaveOutCancel:focus");
    const readOut = page.locator("#sheetLeaveOutLive").filter({ hasText: /A1/ });
    const saysHow = readOut.filter({ hasText: /Press (Ctrl|Cmd)\+S to answer/ });
    const made = downloads.length;
    await settled(page);
    await page.locator("#jadawelGrid").focus();
    let letGo = await holdWorker(page);
    await page.keyboard.press("Control+ArrowDown");
    await page.keyboard.press("Control+s");
    await page.locator("#sheetNameBox").click();
    await page.locator("#sheetNameBox").fill("C3");
    assert.equal(await question.count(), 0, "the save waits for the move");
    await letGo();
    await question.waitFor();
    await saysHow.waitFor({ state: "attached" });
    assert.equal(await focus(), "sheetNameBox");
    await page.keyboard.press("Enter");
    await page.locator('#jadawelWorkspace[data-sheet-active="C3"]').waitFor();
    await settled(page);
    assert.ok(await question.isVisible());
    // Saving again brings the user to the question. Once they are there it is read out again.
    await page.keyboard.press("Control+s");
    await cancelHasFocus.waitFor();
    await page.locator("#sheetLeaveOutLive").evaluate((el) => { el.textContent = ""; });
    await page.keyboard.press("Control+s");
    await readOut.waitFor({ state: "attached" });
    assert.equal(await saysHow.count(), 0, "they are at the question already");
    assert.equal(await focus(), "sheetLeaveOutCancel");
    await page.keyboard.press("Escape");
    await question.waitFor({ state: "detached" });

    // The same in the sheet itself.
    await settled(page);
    await page.locator("#jadawelGrid").focus();
    letGo = await holdWorker(page);
    await page.keyboard.press("Control+ArrowUp");
    await page.keyboard.press("Control+s");
    await page.keyboard.press("Enter");
    assert.equal(await question.count(), 0, "the save waits for the move");
    await letGo();
    await question.waitFor();
    await saysHow.waitFor({ state: "attached" });
    assert.equal(await focus(), "jadawelGrid");
    await page.keyboard.press("Enter");
    await settled(page);
    assert.ok(await question.isVisible());
    // Another entry is not made while the question is open: it is read out with that cell too.
    assert.doesNotMatch((await readOut.textContent())!, /D3/);
    await enter("D3", "!", ["name"]);
    await saysHow.filter({ hasText: /D3/ }).waitFor({ state: "attached" });
    await settled(page);
    assert.equal(await focus(), "sheetNameBox");
    await page.keyboard.press("Control+s");
    await cancelHasFocus.waitFor();
    await page.keyboard.press("Escape");
    await question.waitFor({ state: "detached" });

    // Enter in the command palette asks for the save: that key is not something done since.
    await page.locator("#jadawelGrid").focus();
    await page.keyboard.press("Control+k");
    await page.locator("#commandInput:focus").waitFor();
    await page.keyboard.type("Save a copy");
    await page.locator(".cmd-item.active").filter({ hasText: "Save a copy" }).waitFor();
    await page.keyboard.press("Enter");
    await cancelHasFocus.waitFor();
    await page.keyboard.press("Escape");
    await question.waitFor({ state: "detached" });
    assert.equal(downloads.length, made);

    await page.locator("#sheetDismissRefused").click();
    await page.locator("#sheetRefusedText").filter({ hasText: "two!" }).waitFor();
    await page.locator("#sheetDismissRefused").click();
    await page.locator("#sheetRefusedBanner").waitFor({ state: "detached" });

    // Going back to the entry instead of answering: the notice says that nothing was saved,
    // and the user is in the cell with their text.
    await enter("A1", ".", ["name"]);
    await page.locator("#sheetRefusedText").filter({ hasText: "onemore." }).waitFor();
    await settled(page);
    assert.equal(await notSaved.count(), 0);
    await page.locator("#btnSaveTop").click();
    await cancelHasFocus.waitFor();
    assert.equal(await notSaved.count(), 0);
    await page.locator("#sheetEditRefused").click();
    await notSaved.filter({ hasText: /Not saved, because the entry in .?A1/ }).waitFor();
    assert.equal(await question.count(), 0);
    await page.locator("#sheetInlineEditor:focus").waitFor();
    await settled(page);
    assert.equal(await focus(), "sheetInlineEditor");
    assert.equal(await page.locator("#sheetInlineEditor").inputValue(), "onemore.");
    await page.keyboard.press("Escape");
    assert.equal(downloads.length, made);

    // The browser asks before the page is left as long as such an entry waits, also when
    // nothing in the file was changed.
    const warns = () => page.evaluate(() => !window.dispatchEvent(new Event("beforeunload", { cancelable: true })));
    await closeDoc(page, true);
    await openSheet(page, "rtl-frozen.xlsx", XLSX_MIME, rtlFrozenXlsx);
    await settled(page);
    assert.equal(await warns(), false);
    await enter("A2", "5", ["name"]);
    // Still on its way to the worker.
    assert.equal(await warns(), true);
    await page.locator("#sheetRefusedText").filter({ hasText: "205" }).waitFor();
    await settled(page);
    assert.equal(await warns(), true);
    await page.locator("#btnSaveTop").click();
    await cancelHasFocus.waitFor();
    await page.locator("#sheetDismissRefused").click();
    await page.waitForFunction(() => window.dispatchEvent(new Event("beforeunload", { cancelable: true })));
    // The question ended without an answer. Saving the unchanged file makes up for it.
    await notSaved.filter({ hasText: /in .?A2.* discarded/ }).waitFor();
    assert.equal(await question.count(), 0);
    await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    await notSaved.waitFor({ state: "detached" });
    // Moves that wait for a worker that does not answer are nothing to lose. Typing is.
    await settled(page);
    await page.locator("#jadawelGrid").focus();
    const release = await holdWorker(page);
    await page.keyboard.press("Control+ArrowDown");
    await page.keyboard.press("ArrowDown");
    assert.equal(await page.locator("#jadawelWorkspace").getAttribute("data-sheet-settled"), "false");
    assert.equal(await warns(), false);
    await page.keyboard.type("7");
    assert.equal(await warns(), true);
    await page.keyboard.press("Escape");
    assert.equal(await warns(), false);
    await release();
    await settled(page);
    assert.deepEqual(errors, []);
  });

  test(name + " Jadawel: the empty place of the notice about saved results goes when the sheet is scrolled", async (t) => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    const sales = readFileSync(new URL("./fixtures/desktop/sales-en-light.xlsx", import.meta.url));
    const place = page.locator(".sheet-values-notice");
    const top = () => page.locator("#engineCanvas").evaluate((el) => Math.round(el.getBoundingClientRect().top));
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 844 });
      await openSheet(page, `sales-${width}.xlsx`, XLSX_MIME, sales);
      await page.locator("#sheetCacheOnlyBanner").waitFor();
      await drawn(page);
      const before = await top();
      await goTo(page, "A2");
      await page.keyboard.type("7");
      await page.keyboard.press("Enter");
      await page.locator("#sheetCacheOnlyBanner").waitFor({ state: "hidden" });
      await settled(page);
      // Every formula in it can be calculated, so no other notice takes the place.
      assert.equal(await page.locator("#sheetIncompleteBanner").isVisible(), false);
      assert.equal(await place.count(), 1);
      assert.equal(await top(), before, `${width}: the edit moved the sheet`);
      const box = (await page.locator("#engineCanvas").boundingBox())!;
      await page.mouse.move(box.x + 200, box.y + 150);
      await page.mouse.wheel(0, 200);
      await place.waitFor({ state: "detached" });
      assert.ok(await top() < before, `${width}: the sheet took the place`);
      await settled(page);
      await closeDoc(page, true);
    }
    assert.deepEqual(errors, []);
  });

  test(name + " Jadawel: results that may be out of date are told, before saving and after reopening", async (t) => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log, errors } = await openApp(browser, origin, false);
    const downloads: string[] = [];
    page.on("download", (download) => downloads.push(download.suggestedFilename()));
    const workspace = (stale: boolean) => page.locator(`#jadawelWorkspace[data-sheet-stale="${stale}"]`);
    const banner = page.locator("#sheetStaleBanner");
    const question = page.locator("#sheetLeaveOutDialog");
    const focusedCancel = page.locator("#sheetLeaveOutCancel:focus");
    const [b1, c1] = [page.locator("#grid-cell-r0-c1"), page.locator("#grid-cell-r0-c2")];
    await setLang(page, "en");
    await openSheet(page, "numbers.xlsx", XLSX_MIME, buildMysteryXlsx());
    await settled(page);

    // Saved results are not old ones, and an edit that they do not read leaves them alone.
    await workspace(false).waitFor();
    assert.equal(await b1.getAttribute("data-cell-state"), "cached");
    await goTo(page, "E5");
    await page.keyboard.type("note");
    await page.keyboard.press("Enter");
    await settled(page);
    await workspace(false).waitFor();
    assert.equal(await banner.isVisible(), false);

    await goTo(page, "A1");
    await page.keyboard.type("6");
    await page.keyboard.press("Enter");
    await workspace(true).waitFor();
    await banner.waitFor();
    assert.match(await banner.innerText(), /may be out of date/);
    assert.match((await page.locator("#sheetStaleLive").textContent())!, /may be out of date/);
    await goTo(page, "B1");
    await settled(page);
    const badge = page.locator("#sheetValueStateBadge");
    assert.equal(await badge.innerText(), "May be out of date");
    assert.match((await badge.getAttribute("title"))!, /MYSTERY/);
    assert.match((await b1.getAttribute("aria-description"))!, /May be out of date.*MYSTERY/);
    await page.locator("#sheetLiveStatus").filter({ hasText: /May be out of date.*MYSTERY/ }).waitFor();
    assert.equal(await c1.getAttribute("data-cell-state"), "stale");
    assert.equal(await c1.getAttribute("aria-description"), "May be out of date");

    // No: nothing is saved.
    await page.locator("#btnSaveTop").click();
    await focusedCancel.waitFor();
    assert.match(await question.innerText(), /Save results that may be out of date\?[^]*Excel file keeps a mark/);
    await page.keyboard.press("Escape");
    await question.waitFor({ state: "detached" });
    await page.locator("#sheetExportCsv").click();
    await page.locator("#sheetCsvConfirmBtn").click();
    await focusedCancel.waitFor();
    assert.match(await question.innerText(), /A CSV file cannot keep the marks/);
    await page.locator("#sheetLeaveOutCancel").click();
    await question.waitFor({ state: "detached" });
    await page.waitForTimeout(300);
    assert.deepEqual(downloads, []);

    // Yes, for each file.
    await page.locator("#sheetExportCsv").click();
    await page.locator("#sheetCsvConfirmBtn").click();
    await focusedCancel.waitFor();
    assert.match((await downloadClick(page, "#sheetLeaveOutConfirm")).toString("utf8"), /6,10,11/);
    await page.locator("#btnSaveTop").click();
    await focusedCancel.waitFor();
    const saved = await downloadClick(page, "#sheetLeaveOutConfirm");
    await closeDoc(page, true);

    // The file itself says it, without any calculation. Untouched, it is given back as it is.
    await openSheet(page, "numbers-again.xlsx", XLSX_MIME, saved);
    await settled(page);
    await page.locator('#jadawelWorkspace[data-sheet-stale="true"][data-sheet-cache-only="true"][data-sheet-incomplete="false"]').waitFor();
    assert.ok(await banner.isVisible());
    assert.equal(await page.locator("#sheetCacheOnlyBanner").isVisible(), false);
    assert.equal(await b1.getAttribute("data-cell-state"), "stale");
    assert.deepEqual(await downloadClick(page, "#btnSaveTop"), saved);
    assert.equal(await question.count(), 0);
    await setLang(page, "ar");
    assert.match(await banner.innerText(), /قد تكون بعض النتائج قديمة/);
    await setLang(page, "en");

    // With a value instead of the formula nothing is old any more, and saving asks nothing.
    await goTo(page, "B1");
    await page.keyboard.type("1");
    await page.keyboard.press("Enter");
    await workspace(false).waitFor();
    await settled(page);
    assert.equal(await banner.isVisible(), false);
    assert.equal(await c1.getAttribute("aria-description"), null);
    assert.ok((await downloadClick(page, "#btnSaveTop")).length > 0);
    assert.doesNotMatch(log.join("\n"), /MYSTERY|numbers(-again)?\.xlsx/);
    assert.deepEqual(errors, []);
  });

  test(name + " Jadawel: a question about old results ends with the same save, and never makes a second file", async (t) => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin, false);
    let downloads = 0;
    page.on("download", () => downloads++);
    const workspace = (stale: boolean) => page.locator(`#jadawelWorkspace[data-sheet-stale="${stale}"]`);
    const question = page.locator("#sheetLeaveOutDialog");
    const original = buildMysteryXlsx();
    const ask = async () => {
      await goTo(page, "A1");
      await page.keyboard.type("6");
      await page.keyboard.press("Enter");
      await workspace(true).waitFor();
      await settled(page);
      await page.locator("#btnSaveTop").click();
      await page.locator("#sheetLeaveOutCancel:focus").waitFor();
    };
    await setLang(page, "en");
    await openSheet(page, "numbers.xlsx", XLSX_MIME, original);
    await settled(page);

    // Undone, the file is the original again and is given back as it came.
    await ask();
    await page.locator("#sheetUndoBtn").click();
    await settled(page);
    assert.ok(await question.isVisible());
    assert.deepEqual(await downloadClick(page, "#btnSaveTop"), original);
    await question.waitFor({ state: "detached" });
    assert.equal(downloads, 1);

    // The same question later is a new one. The formula is replaced, and the save and the answer
    // are both there before the worker can say anything.
    await ask();
    await goTo(page, "B1");
    await settled(page);
    await page.keyboard.type("1");
    const [made] = await Promise.all([
      page.waitForEvent("download"),
      page.evaluate(() => {
        for (const id of ["btnSaveTop", "sheetLeaveOutConfirm"]) document.getElementById(id)!.click();
      }),
    ]);
    assert.ok(await made.path());
    await question.waitFor({ state: "detached" });
    await settled(page);
    await page.waitForTimeout(500);
    assert.equal(downloads, 2);

    // And a save after that is made.
    await downloadClick(page, "#btnSaveTop");
    assert.equal(downloads, 3);
    assert.deepEqual(errors, []);
  });

  test(name + " Jadawel: confirm a reversed table range, undo, recover and reopen", async (t) => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin, false);
    const grid = page.locator("#jadawelGrid");
    const open = page.locator("#sheetTableBtn");
    const dialog = page.locator("#sheetTableDialog");
    const headers = page.locator("#sheetTableHeaders");
    const create = page.locator("#sheetTableCreate");
    const select = async () => {
      await goTo(page, "C10");
      await grid.press("Shift+ArrowUp");
      await grid.press("Shift+ArrowUp");
      await grid.press("Shift+ArrowLeft");
      await settled(page);
      await open.click();
      await dialog.waitFor();
      assert.equal(await page.locator("#sheetTableRange").textContent(), "B8:C10");
    };
    const tables = (bytes: Buffer) => [...unzip(bytes)]
      .filter(([part]) => /^xl\/tables\/[^/]+\.xml$/.test(part))
      .map(([, xml]) => xml.toString());
    await setLang(page, "en");
    await openSheet(page, "table.xlsx", XLSX_MIME, buildRoomXlsx());
    await settled(page);
    assert.equal(await open.getAttribute("aria-label"), "Create table");
    await open.click();
    assert.ok(await headers.isDisabled());
    assert.ok(!await headers.isChecked());
    await page.locator("#sheetTableCancel").click();
    await select();
    await headers.press("Escape");
    await dialog.waitFor({ state: "detached" });
    assert.ok(await page.locator("#sheetUndoBtn").isDisabled());

    // An old confirmation cannot follow the selection to a different range.
    await select();
    await goTo(page, "B8");
    await dialog.waitFor({ state: "detached" });
    await pasteText(page, "Item\tPrice\nTea\t12\nCoffee\t18");
    await settled(page);
    await select();
    assert.ok(await headers.isChecked());
    const resume = await holdWorker(page);
    await create.click();
    assert.equal(await page.getByText(/Table created\./).count(), 0);
    assert.ok(await resume() > 0);
    await page.waitForFunction(() => document.body.innerText.includes("Table created."));
    await settled(page);
    // The revision update must leave the confirmation in the live status bar.
    assert.equal(await page.locator("#statusFile").textContent(), "Table created. Save as XLSX to keep it.");
    await holdWorker(page);
    await grid.press("Control+ArrowUp");
    assert.ok(await page.evaluate(() => (window as unknown as { __break: () => number }).__break()) > 0);
    await page.locator('#enginePanel[data-engine-generation="2"][data-engine-status="ready"]').waitFor();
    await settled(page);
    const save = () => downloadClick(page, "#btnSaveTop");
    const made = tables(await save());
    assert.equal(made.length, 1);
    assert.match(made[0]!, /<table [^>]*ref="B8:C10"/);
    assert.match(made[0]!, /<tableColumn [^>]*name="Price"/);
    await page.locator("#sheetUndoBtn").click();
    await settled(page);
    assert.deepEqual(tables(await save()), []);
    await goTo(page, "C10");
    await settled(page);
    assert.equal(await page.locator("#grid-cell-r9-c2").textContent(), "18");
    // A numeric header would turn the price into text. A refusal leaves Redo intact.
    await grid.press("Shift+ArrowUp");
    await settled(page);
    await open.click();
    await create.click();
    await page.waitForFunction(() => document.body.innerText.includes("uncheck the header option"));
    await settled(page);
    assert.equal(await page.locator("#grid-cell-r8-c2").textContent(), "12");
    assert.ok(await page.locator("#sheetRedoBtn").isEnabled());
    await page.locator("#sheetRedoBtn").click();
    await settled(page);
    const saved = await save();
    assert.deepEqual(tables(saved), made);
    await closeDoc(page, true);

    await setLang(page, "ar");
    await openSheet(page, "reopened.xlsx", XLSX_MIME, saved);
    await select();
    assert.equal(await open.getAttribute("aria-label"), "إنشاء جدول");
    await create.click();
    await page.waitForFunction(() => document.body.innerText.includes("لم يُنشأ الجدول"));
    await settled(page);
    assert.ok(await page.locator("#sheetUndoBtn").isDisabled());
    await goTo(page, "E9");
    await grid.press("Shift+ArrowUp");
    await settled(page);
    await open.click();
    await headers.uncheck();
    await create.click();
    await settled(page);
    assert.equal(await page.locator("#statusFile").textContent(), "أُنشئ الجدول. احفظ الملف بصيغة XLSX للاحتفاظ به.");
    const both = tables(await save());
    assert.equal(both.length, 2);
    assert.ok(both.some(xml => /<table [^>]*ref="E8:E9"[^>]*headerRowCount="0"/.test(xml)));
    assert.deepEqual(errors, []);
  });

  test(name + " Jadawel: ordered range copy and a confirmed lossless cut", async (t) => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin, false);
    await setLang(page, "ar");
    await openSheet(page, "clipboard.xlsx", XLSX_MIME, rtlFrozenXlsx);
    const grid = page.locator("#jadawelGrid");
    const formula = page.locator("#sheetFormulaInput");
    // Simulate the browser's promised ClipboardItem so all three engines can exercise
    // rejection and delayed write acknowledgement without touching the system clipboard.
    await page.evaluate(() => {
      type Data = Record<string, Promise<Blob>>;
      class Item {
        data: Data;
        constructor(data: Data) { this.data = data; }
      }
      Object.defineProperty(window, "ClipboardItem", { configurable: true, value: Item });
      const state = document.documentElement.dataset;
      state.writes = "0";
      Object.defineProperty(navigator, "clipboard", { configurable: true, value: {
        async write([item]: Item[]) {
          state.writes = String(Number(state.writes) + 1);
          const mode = state.mode;
          if (mode === "deny") throw new DOMException("Denied", "NotAllowedError");
          const blob = await item.data["text/plain"];
          state.received = await blob.text();
          if (mode === "navigate") {
            // Exercise the pending paste and navigation inside the promised write.
            // No browser-driver round trips race the three-second write deadline.
            const grid = document.querySelector("#jadawelGrid")!;
            const data = new DataTransfer();
            data.setData("text/plain", "stale\tclipboard");
            const paste = new ClipboardEvent("paste", { bubbles: true, cancelable: true });
            Object.defineProperty(paste, "clipboardData", { value: data });
            await new Promise<void>((resolve) => {
              const notice = new MutationObserver(() => {
                if (!/still updating|جارٍ تحديث الحافظة/.test(document.body.innerText)) return;
                notice.disconnect();
                resolve();
              });
              notice.observe(document.body, { childList: true, characterData: true, subtree: true });
              grid.dispatchEvent(paste);
            });
            grid.dispatchEvent(new KeyboardEvent("keydown", {
              key: "ArrowUp", code: "ArrowUp", bubbles: true, cancelable: true,
            }));
          }
          state.finished = state.writes;
        },
      } });
    });
    const gesture = async (cut: boolean, mode = "ok") => {
      const taken = await grid.evaluate((el, { cut, mode }) => {
        document.documentElement.dataset.mode = mode;
        const handled = !el.dispatchEvent(new KeyboardEvent("keydown", {
          key: cut ? "ء" : "ؤ", code: cut ? "KeyX" : "KeyC", ctrlKey: !cut, metaKey: cut,
          bubbles: true, cancelable: true,
        }));
        el.dispatchEvent(new Event(cut ? "cut" : "copy", { bubbles: true, cancelable: true }));
        return handled && document.activeElement === el;
      }, { cut, mode });
      assert.ok(taken);
    };
    const cancelled = () => page.waitForFunction(() =>
      /Clipboard action cancelled|أُلغيت عملية الحافظة/.test(document.body.innerText));
    const at = async (address: string) => {
      await goTo(page, address);
      await settled(page);
      return formula.inputValue();
    };
    await at("A8");
    const quoted = 'أ\t"say ""hi"""\n"two\nlines"\t';
    await pasteText(page, quoted);
    await gesture(false);
    await page.waitForFunction(() => document.documentElement.dataset.finished === "1");
    assert.equal(await page.evaluate(() => document.documentElement.dataset.received), quoted);
    assert.equal(await page.evaluate(() => document.documentElement.dataset.writes), "1");
    // A composition or an event in a native field stays with the browser.
    assert.ok(await grid.evaluate((el) => el.dispatchEvent(new KeyboardEvent("keydown", {
      key: "ؤ", code: "KeyC", ctrlKey: true, isComposing: true, bubbles: true, cancelable: true,
    }))));
    assert.ok(await formula.evaluate((el) => el.dispatchEvent(
      new Event("cut", { bubbles: true, cancelable: true }))));
    const original = "=SUM(A1:A3)";
    assert.equal(await at("A4"), original);
    await gesture(true, "deny");
    await cancelled();
    assert.equal(await at("A4"), original);
    await gesture(true, "navigate");
    await page.waitForFunction(() => document.documentElement.dataset.finished === "3");
    assert.equal(await page.evaluate(() => document.documentElement.dataset.received), "60");
    await page.waitForFunction(() => /Values copied|نُسخت القيم/.test(document.body.innerText));
    await page.locator('#jadawelWorkspace[data-sheet-active="A3"]').waitFor();
    assert.equal(await at("D8"), "");
    assert.equal(await at("A4"), original);
    await gesture(true);
    await page.waitForFunction(() => /Cut ready|الخلايا جاهزة للقص/.test(document.body.innerText));
    // A pending navigation has no trustworthy destination yet. It must not
    // consume the cut or queue a paste to run after the worker catches up.
    const resume = await holdWorker(page);
    await grid.press("Control+ArrowUp");
    await pasteText(page, "60");
    await page.waitForFunction(() => /Too much is waiting|هناك الكثير بانتظار الورقة/.test(document.body.innerText));
    assert.ok(await resume() > 0);
    await settled(page);
    assert.equal(await at("D8"), "");
    // Dismissing the prompt changes neither range and leaves the same cut available.
    page.once("dialog", (dialog) => void dialog.dismiss());
    await pasteText(page, "60");
    await settled(page);
    assert.equal(await formula.inputValue(), "");
    page.once("dialog", (dialog) => void dialog.accept());
    await pasteText(page, "60");
    await settled(page);
    assert.equal(await formula.inputValue(), original);
    assert.equal(await at("A4"), "");
    await grid.press("Control+z");
    await settled(page);
    assert.equal(await at("A4"), original);
    assert.equal(await at("D8"), "");
    assert.equal(await page.evaluate(() => document.documentElement.dataset.writes), "4");

    // An intervening edit invalidates even a successful cut with identical text.
    assert.equal(await at("A4"), original);
    await gesture(true);
    await page.waitForFunction(() => document.documentElement.dataset.finished === "5");
    await at("D8");
    await formula.fill("new edit");
    await formula.press("Enter");
    await settled(page);
    assert.equal(await at("D8"), "new edit");
    await pasteText(page, "60");
    await cancelled();
    assert.equal(await at("D8"), "new edit");
    assert.equal(await at("A4"), original);

    // Use the automatic restart, then stop with an unacknowledged move
    // and a dependent Undo. Retry must preserve the last acknowledged edit.
    const crashHeld = async () => {
      const lost = await page.evaluate(() => (window as unknown as { __break: () => number }).__break());
      assert.ok(lost > 0);
    };
    await holdWorker(page);
    await grid.press("Control+ArrowUp");
    await crashHeld();
    await page.locator('#enginePanel[data-engine-generation="2"][data-engine-status="ready"]').waitFor();
    await settled(page);
    assert.equal(await at("A4"), original);
    await gesture(true);
    await page.waitForFunction(() => document.documentElement.dataset.finished === "6");
    assert.equal(await at("D8"), "new edit");
    await holdWorker(page);
    page.once("dialog", (dialog) => void dialog.accept());
    await pasteText(page, "60");
    await grid.press("Control+z");
    await crashHeld();
    await page.locator('#enginePanel[data-engine-status="stopped"]').waitFor();
    await page.locator("#engineRetry").click();
    await settled(page);
    assert.equal(await at("A4"), original);
    assert.equal(await at("D8"), "new edit");
    await grid.press("Control+z");
    await settled(page);
    assert.equal(await at("D8"), "");
    assert.deepEqual(errors, []);
  });

  test(name + " Jadawel: paste, Arabic command keys and XLSX reopen in both directions", async (t) => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin, false);
    const grid = page.locator("#jadawelGrid");
    const keys = { KeyZ: "ئ", KeyY: "غ", KeyD: "ي", KeyR: "ق" };
    const command = async (code: keyof typeof keys, metaKey = false, shiftKey = false) => {
      await grid.focus();
      const taken = await grid.evaluate((el, init) =>
        !el.dispatchEvent(new KeyboardEvent("keydown", { ...init, bubbles: true, cancelable: true })),
        { key: keys[code], code, ctrlKey: !metaKey, metaKey, shiftKey });
      assert.ok(taken, code);
      await settled(page);
    };
    const block = async () => {
      await settled(page);
      return Promise.all(["r7-c0", "r7-c1", "r8-c0", "r8-c1"].map((id) =>
        page.locator("#grid-cell-" + id).textContent()));
    };
    for (const rtl of [false, true]) {
      await setLang(page, rtl ? "ar" : "en");
      await openSheet(page, "paste.xlsx", XLSX_MIME, rtl ? rtlFrozenXlsx : buildRoomXlsx());
      await goTo(page, "A8");
      assert.equal(await grid.getAttribute("dir"), rtl ? "rtl" : "ltr");
      const before = await block();
      // A later field exceeds the engine limit. The first field and history stay intact.
      await pasteText(page, "early\t" + "x".repeat(32_768));
      await page.waitForFunction(() => /Nothing was pasted|لم يُلصق أي شيء/.test(document.body.innerText));
      assert.deepEqual(await block(), before);
      assert.ok(await page.locator("#sheetUndoBtn").isDisabled());
      await goTo(page, "A8");
      const expected = ["أول", "=1+1", "third", "last"];
      await pasteText(page, "أول\t\"=1+1\"\r\nthird\tlast\r\n");
      assert.deepEqual(await block(), expected);
      await command("KeyZ");
      assert.deepEqual(await block(), before);
      await command("KeyY", true);
      assert.deepEqual(await block(), expected);

      await command("KeyD");
      assert.deepEqual(await block(), ["أول", "=1+1", "أول", "=1+1"]);
      await command("KeyZ", true);
      await command("KeyR", true);
      assert.deepEqual(await block(), ["أول", "أول", "third", "third"]);
      await command("KeyZ");
      await command("KeyZ", true, true);
      assert.deepEqual(await block(), ["أول", "أول", "third", "third"]);
      await command("KeyZ");
      assert.deepEqual(await block(), expected);

      const saved = await downloadClick(page, "#btnSaveTop");
      await closeDoc(page, true);
      await openSheet(page, "reopened.xlsx", XLSX_MIME, saved);
      await goTo(page, "A8");
      assert.deepEqual(await block(), expected);
      await goTo(page, "B8");
      await settled(page);
      assert.equal(await page.locator("#sheetFormulaInput").inputValue(), "'=1+1");
      await closeDoc(page);
    }
    assert.deepEqual(errors, []);
  });

  test(name + " Jadawel: columns and rows make room for what is typed, also after a crash, and undo takes it back", async (t) => {
    const { state, origin } = await serve(t);
    // Well after the edits and the first save. The test checks that it did not come sooner.
    state.traps = [150];
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log, errors } = await openApp(browser, origin, false);
    await openSheet(page, "room.xlsx", XLSX_MIME, buildRoomXlsx());
    const save = async () => savedSizes(await downloadClick(page, "#btnSaveTop"));
    const first = savedSizes(buildRoomXlsx());
    assert.deepEqual(first, { widths: [0, 6, 0, 0], heights: [0, 0, 0, 21] });

    const edits = [
      ["A1", "1234567890"],
      ["B1", "1234567890"],
      ["D1", "\u0661\u0662\u0663\u0664\u0665\u0666\u0667\u0668\u0669\u0660\u0661"],
      ["C2", "Total revenue by region and by month"],
      ["C3", "إجمالي الإيرادات حسب المنطقة وحسب الشهر"],
      ["C4", "Total revenue by region and by month"],
    ] as const;
    for (const [address, text] of edits) {
      await goTo(page, address);
      await page.locator("#sheetFormulaInput").fill(text);
      await page.locator("#sheetFormulaInput").press("Enter");
      const cell = `#grid-cell-r${Number(address[1]) - 1}-c${address.charCodeAt(0) - 65}`;
      await page.waitForFunction((sel) => document.querySelector(sel)?.textContent, cell);
      await settled(page);
    }
    // A paste must replay as one edit alongside ordinary typed entries.
    await goTo(page, "A7");
    await pasteText(page, "first\tlast");
    await page.waitForFunction(() => document.querySelector("#grid-cell-r6-c1")?.textContent === "last");
    await settled(page);
    const typed = await save();
    // The usual column is about 9 wide and the usual row 15 high. What somebody chose stays.
    const [a, b, c, d] = typed.widths as [number, number, number, number];
    assert.ok(a > 9 && d > a, "numbers, also in Arabic digits: " + JSON.stringify(typed));
    assert.deepEqual([b, c], [6, 0]);
    assert.ok(typed.heights[1]! > 25 && typed.heights[2]! > 25, "wrapped text: " + JSON.stringify(typed));
    assert.equal(typed.heights[3], 21);

    assert.equal(await page.locator("#enginePanel").getAttribute("data-engine-generation"), "1");
    for (let i = 0; i < 300; i += 1) {
      if ((await page.locator("#enginePanel").getAttribute("data-engine-generation")) === "2") break;
      await page.locator(i % 2 ? "#sheetZoomOut" : "#sheetZoomIn").click();
      await page.waitForTimeout(60);
    }
    await page.locator('#enginePanel[data-engine-generation="2"][data-engine-status="ready"]').waitFor();
    await settled(page);
    assert.match(log.join("\n"), /worker\.replay/);
    assert.deepEqual(await save(), typed);
    await goTo(page, "A7");
    await settled(page);
    const pasted = () => Promise.all(["#grid-cell-r6-c0", "#grid-cell-r6-c1"].map((id) => page.locator(id).textContent()));
    assert.deepEqual(await pasted(), ["first", "last"]);
    await page.locator("#sheetUndoBtn").click();
    await settled(page);
    assert.deepEqual(await pasted(), ["", ""]);

    for (const _ of edits) {
      await page.locator("#sheetUndoBtn").click();
      await settled(page);
    }
    assert.deepEqual(await save(), first);

    // A number that is pasted gets the same room as one that is typed. The desktop does not do
    // that yet: https://github.com/Hamza-Labs-Core/Jadawel/issues/299
    await goTo(page, "A1");
    await pasteText(page, "5\t1234567890\n12345678901\tText");
    await page.waitForFunction(() => document.querySelector("#grid-cell-r1-c1")?.textContent === "Text");
    await settled(page);
    assert.deepEqual((await save()).widths, [d, 6, 0, 0]);
    await page.locator("#sheetUndoBtn").click();
    await settled(page);
    assert.deepEqual(await save(), first);
    assert.deepEqual(errors, []);
  });
}
