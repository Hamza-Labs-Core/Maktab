/**
 * S01-05 browser contract: Jadawel virtual grid, browser clocks (`performance.now()` +
 * local JS `Date`) and formula bar across Chromium, Firefox and WebKit.
 *
 * Verifies:
 * - Transfer gates (<= 750 KiB launcher, <= 4 MiB cold Jadawel worker + Base fonts)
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
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { test, type TestContext } from "node:test";
import { gzipSync } from "node:zlib";
import { type CDPSession, chromium, firefox, webkit, type Browser, type Page } from "playwright";
import { CANONICAL_HOST, handleRequest } from "../../workers/edge-gateway/src/index.ts";
import {
  buildKeyboardNavXlsx,
  buildRandomInputXlsx,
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

const dir = "workers/edge-gateway/public";
const manifest = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
const trapSource = readFileSync(new URL("./fixtures/trap.mjs", import.meta.url), "utf8");
const rtlFrozenXlsx = readFileSync(new URL("./fixtures/rtl-frozen.xlsx", import.meta.url));
const calendarXlsx = readFileSync(new URL("./fixtures/calendar.xlsx", import.meta.url));
const sparse500kXlsx = buildSparseWorkloadXlsx(500_000);
const keyboardNavXlsx = buildKeyboardNavXlsx();

async function serve(t: TestContext) {
  const state = { served: [] as Array<{ path: string; bytes: number }>, traps: [] as number[] };
  const server = createServer(async (req, res) => {
    const path = req.url!;
    let injected = false;
    const response = await handleRequest(
      new Request("https://" + CANONICAL_HOST + path, { method: req.method }),
      {
        ASSETS: {
          async fetch(request) {
            const asset = new URL(request.url).pathname;
            let raw = readFileSync(join(dir, asset));
            if (asset === manifest.workers.jadawel && state.traps.length) {
              injected = true;
              const after = String(state.traps.shift());
              raw = Buffer.concat([
                raw,
                Buffer.from("\n" + trapSource.replace('"__TRAP_AFTER__"', after)),
              ]);
            }
            if (asset.endsWith(".woff2") || asset.endsWith(".bin")) return new Response(raw);
            return new Response(gzipSync(raw, { level: 9 }), {
              headers: { "content-encoding": "gzip" },
            });
          },
        },
      },
    );
    const body = Buffer.from(await response.arrayBuffer());
    const headers = Object.fromEntries(response.headers);
    if (injected) headers["cache-control"] = "no-store";
    if (path !== "/favicon.ico") state.served.push({ path, bytes: body.length });
    res.writeHead(response.status, headers);
    res.end(body);
  });
  server.listen(0, "127.0.0.1");
  t.after(() => server.close());
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  return { state, origin: "http://127.0.0.1:" + address.port };
}

async function openApp(browser: Browser, origin: string, forceRgba = false) {
  const context = await browser.newContext({
    locale: "en-US",
    viewport: { width: 1440, height: 1100 },
    reducedMotion: "reduce",
    acceptDownloads: true,
  });
  const page = await context.newPage();
  const log: string[] = [];
  const external: string[] = [];
  const errors: string[] = [];
  page.on("console", (msg) => log.push(msg.text()));
  page.on("pageerror", (err) => errors.push(err.message));
  page.on("request", (request) => {
    if (new URL(request.url()).origin !== origin) external.push(request.url());
  });
  if (forceRgba) {
    await page.addInitScript(() => {
      Object.defineProperty(window, "OffscreenCanvas", {
        configurable: true,
        writable: true,
        value: undefined,
      });
    });
  }
  await page.goto(origin);
  await page.locator("#btnOpenMain").waitFor();
  return { context, page, log, external, errors };
}

async function openSheet(page: Page, name: string, mimeType: string, buffer: Buffer) {
  await page.locator("#fileInput").setInputFiles({ name, mimeType, buffer });
  await page.locator("#jadawelWorkspace").waitFor();
  await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor();
}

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

/** Small generator with a fixed seed (mulberry32), so a failing run can be repeated. */
function seeded(seed: number) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

type Step =
  | { kind: "key"; key: string }
  | { kind: "type"; text: string }
  | { kind: "paste"; text: string }
  | { kind: "cell"; row: number; col: number }
  | { kind: "canvas"; x: number; y: number }
  | { kind: "tab"; sheet: number }
  | { kind: "name"; addr: string }
  // Text the way people type it in Arabic and with accents: the one-key لا, a dead key
  // and an input method. Chromium is driven at the key level, the others by their text.
  | { kind: "lam" }
  | { kind: "dead" }
  | { kind: "ime"; text: string };

const GRID_KEYS = [
  "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Tab", "Shift+Tab", "Enter", "Shift+Enter",
  "Shift+ArrowDown", "Shift+ArrowRight", "Control+ArrowDown", "Control+ArrowRight",
  "Control+ArrowUp", "Control+ArrowLeft", "Home", "End", "Delete", "Backspace", "F2", "Escape",
  "Control+d", "Control+z", "Control+y", "Control+Home",
];
// Keys that leave the caret where it is: a key that moves it in text that is still on
// its way keeps the draft open on purpose, which a slow run would not do.
const EDITOR_KEYS = ["Enter", "Tab", "Shift+Enter", "Shift+Tab", "Escape", "Backspace", "Delete"];
const LETTERS = "ab12345 xy";

async function settled(page: Page) {
  const ready = () =>
    document.querySelector("#jadawelWorkspace")?.getAttribute("data-sheet-settled") === "true" &&
    document.querySelector("#enginePanel")?.getAttribute("data-engine-status") === "ready";
  await page.waitForFunction(ready);
  // A view asked for after the last edit may still be on its way.
  await page.waitForTimeout(40);
  await page.waitForFunction(ready);
}

async function sheetState(page: Page) {
  return page.evaluate(() => {
    const cells: string[] = [];
    for (let r = 0; r < 12; r++) {
      for (let c = 0; c < 9; c++) {
        cells.push(document.querySelector(`#grid-cell-r${r}-c${c}`)?.textContent ?? "-");
      }
    }
    const wrap = document.querySelector("#sheetInlineEditorWrap");
    return {
      active: document.querySelector("#jadawelWorkspace")?.getAttribute("data-sheet-active"),
      sheet: document.querySelector("#sheetTabs .sheet-tab.active")?.getAttribute("data-sheet-tab"),
      editor: wrap?.classList.contains("open")
        ? (document.querySelector("#sheetInlineEditor") as HTMLInputElement).value
        : null,
      refused: document.querySelector("#sheetRefusedText")?.textContent ?? null,
      cells,
    };
  });
}

async function editorOpen(page: Page) {
  return page.evaluate(() => document.querySelector("#sheetInlineEditorWrap")?.classList.contains("open") ?? false);
}

const cdpSessions = new WeakMap<Page, CDPSession>();
async function cdpOf(page: Page): Promise<CDPSession | null> {
  if (page.context().browser()?.browserType().name() !== "chromium") return null;
  let session = cdpSessions.get(page);
  if (!session) {
    session = await page.context().newCDPSession(page);
    cdpSessions.set(page, session);
  }
  return session;
}

async function play(page: Page, step: Step) {
  switch (step.kind) {
    case "lam": {
      const cdp = await cdpOf(page);
      if (!cdp) return page.keyboard.type("لا");
      await cdp.send("Input.dispatchKeyEvent", { type: "keyDown", key: "لا", code: "KeyB", text: "لا", unmodifiedText: "لا", windowsVirtualKeyCode: 66 });
      return cdp.send("Input.dispatchKeyEvent", { type: "keyUp", key: "لا", code: "KeyB", windowsVirtualKeyCode: 66 });
    }
    case "dead": {
      const cdp = await cdpOf(page);
      if (!cdp) return page.keyboard.type("é");
      await cdp.send("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "Dead", code: "Quote", windowsVirtualKeyCode: 222 });
      await cdp.send("Input.dispatchKeyEvent", { type: "keyUp", key: "Dead", code: "Quote", windowsVirtualKeyCode: 222 });
      await cdp.send("Input.dispatchKeyEvent", { type: "keyDown", key: "é", code: "KeyE", text: "é", windowsVirtualKeyCode: 69 });
      return cdp.send("Input.dispatchKeyEvent", { type: "keyUp", key: "é", code: "KeyE", windowsVirtualKeyCode: 69 });
    }
    case "ime": {
      const cdp = await cdpOf(page);
      if (!cdp) return page.keyboard.insertText(step.text);
      await cdp.send("Input.imeSetComposition", { text: step.text.slice(0, 1), selectionStart: 1, selectionEnd: 1 });
      return cdp.send("Input.insertText", { text: step.text });
    }
    case "key":
      return page.keyboard.press(step.key);
    case "type":
      return page.keyboard.type(step.text);
    case "paste":
      return page.evaluate((text) => {
        const data = new DataTransfer();
        data.setData("text/plain", text);
        const target = document.activeElement ?? document.body;
        target.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
      }, step.text);
    case "cell":
      if (await page.locator("#sheetGridMode").getAttribute("aria-pressed") === "false") {
        await page.locator("#sheetGridMode").click();
      }
      return page.locator(`#grid-cell-r${step.row}-c${step.col}`).click();
    case "canvas": {
      const canvas = page.locator("#enginePanel canvas").first();
      const box = await canvas.boundingBox();
      assert.ok(box);
      return canvas.dispatchEvent("click", { clientX: box.x + step.x, clientY: box.y + step.y });
    }
    case "tab":
      await page.locator(`#sheetTabs [data-sheet-tab="${step.sheet}"]`).click();
      return page.locator("#jadawelGrid").focus();
    case "name":
      await page.locator("#sheetNameBox").fill(step.addr);
      return page.locator("#sheetNameBox").press("Enter");
  }
}

/** Open the random-input workbook in a page whose worker messages can be held back. */
async function openSlowable(browser: Browser, origin: string) {
  const opened = await openApp(browser, origin, false);
  await opened.page.close();
  const page = await opened.context.newPage();
  const errors: string[] = [];
  page.on("pageerror", (err) => errors.push(err.message));
  // Every message to the worker leaves `__delay` ms after the one before it, in order.
  await page.addInitScript(() => {
    const w = window as unknown as { __delay: number };
    w.__delay = 0;
    const post = Worker.prototype.postMessage;
    let last = 0;
    const queue: Array<() => void> = [];
    const flush = () => {
      const next = queue.shift();
      if (next) next();
    };
    Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
      const at = Math.max(performance.now() + w.__delay, last);
      last = at;
      const send = () => (post as (...a: unknown[]) => void).apply(this, args);
      if (queue.length === 0 && at <= performance.now()) {
        send();
      } else {
        queue.push(send);
        setTimeout(flush, Math.max(0, at - performance.now()));
      }
    } as typeof Worker.prototype.postMessage;
  });
  await page.goto(origin);
  await page.locator("#btnOpenMain").waitFor();
  await openSheet(page, "random-input.xlsx", XLSX_MIME, randomInputXlsx);
  await page.locator("#jadawelGrid").focus();
  await settled(page);
  return { page, errors };
}

const XLSX_MIME = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const randomInputXlsx = buildRandomInputXlsx();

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
      await closeDoc(page);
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

  test(
    name + " Jadawel: random keys, clicks and pastes with a slow worker end as the same input given slowly",
    async (t) => {
      const { origin } = await serve(t);
      const browser = await engine.launch();
      t.after(() => browser.close());
      for (const seed of [20261220, 7, 31337, 4242, 90210]) {
        const random = seeded(seed);
        function pick<T>(items: readonly T[]): T {
          return items[Math.floor(random() * items.length)];
        }
        const word = () => Array.from({ length: 1 + Math.floor(random() * 3) }, () => pick([...LETTERS])).join("").trim() || "a";
        const slow = await openSlowable(browser, origin);
        const fast = await openSlowable(browser, origin);
        // Sheets whose view may have scrolled, and the sheet shown.
        const scrolled = new Set<number>();
        let sheetShown = 1;
        for (let burst = 0; burst < 3; burst++) {
          // Steps are chosen while the slow run plays them, so each fits the state it meets.
          const steps: Step[] = [];
          let clicksSafe = !scrolled.has(sheetShown);
          for (let n = 0; n < 14; n++) {
            const open = await editorOpen(slow.page);
            const roll = random();
            let step: Step;
            if (roll < 0.34) step = { kind: "key", key: pick(open ? EDITOR_KEYS : GRID_KEYS) };
            else if (roll < 0.52) step = { kind: "type", text: word() };
            else if (roll < 0.58) step = pick<Step>([{ kind: "lam" }, { kind: "dead" }, { kind: "ime", text: pick(["中文", "日本", "가"]) }]);
            else if (roll < 0.66) step = { kind: "paste", text: word() };
            else if (roll < 0.76 && clicksSafe) {
              const cells = await slow.page.evaluate(() =>
                Array.from(document.querySelectorAll("#jadawelGrid .sheet-a11y-cell"))
                  .map((el) => ({
                    row: Number(el.getAttribute("data-row")),
                    col: Number(el.getAttribute("data-col")),
                  }))
                  .filter((c) => c.row < 8 && c.col < 7),
              );
              const chosen = pick(cells);
              step = { kind: "cell", row: chosen.row, col: chosen.col };
            }
            else if (roll < 0.86 && clicksSafe) step = { kind: "canvas", x: 80 + Math.floor(random() * 380), y: 30 + Math.floor(random() * 190) };
            else if (roll < 0.92) step = { kind: "tab", sheet: 1 + Math.floor(random() * 2) };
            else step = { kind: "name", addr: pick(["A1", "B3", "C3", "D2", "F2", "E6"]) };
            steps.push(step);
            await play(slow.page, step);
            await settled(slow.page);
            const at = await slow.page.evaluate(() => document.querySelector("#jadawelWorkspace")?.getAttribute("data-sheet-active") ?? "A1");
            const match = /^([A-Z]+)(\d+)$/.exec(at);
            const far = !match || match[1].length > 1 || match[1] > "H" || Number(match[2]) > 14;
            // A click lands on the cell the earlier steps lead to, also after a sheet change.
            // Once the view has scrolled the fast run may show another picture: no clicks then.
            if (step.kind === "tab") {
              sheetShown = step.sheet;
              clicksSafe = !scrolled.has(sheetShown);
            }
            if (far) {
              scrolled.add(sheetShown);
              clicksSafe = false;
            }
          }
          // The same steps, as fast as the keyboard goes, with every worker message held back.
          await fast.page.evaluate(() => { (window as unknown as { __delay: number }).__delay = 70; });
          for (const step of steps) await play(fast.page, step);
          await fast.page.evaluate(() => { (window as unknown as { __delay: number }).__delay = 0; });
          await settled(fast.page);
          const label = `seed ${seed}, burst ${burst}: ${JSON.stringify(steps)}`;
          assert.deepEqual(await sheetState(fast.page), await sheetState(slow.page), label);
          // Next burst from A1, with any open entry entered.
          for (const run of [slow, fast]) {
            await run.page.locator("#jadawelGrid").focus();
            await run.page.keyboard.press("Control+Home");
            await settled(run.page);
          }
          assert.deepEqual(await sheetState(fast.page), await sheetState(slow.page), label + " after Ctrl+Home");
          scrolled.delete(sheetShown);
        }
        // Both sheets hold the same.
        for (const sheet of [1, 2]) {
          for (const run of [slow, fast]) {
            await play(run.page, { kind: "tab", sheet });
            await settled(run.page);
          }
          assert.deepEqual(await sheetState(fast.page), await sheetState(slow.page), `seed ${seed}, sheet ${sheet}`);
        }
        assert.deepEqual(slow.errors, []);
        assert.deepEqual(fast.errors, []);
        await slow.page.context().close();
        await fast.page.context().close();
      }
    },
  );
}
