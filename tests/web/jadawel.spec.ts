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
import { chromium, firefox, webkit, type Browser, type Page } from "playwright";
import { CANONICAL_HOST, handleRequest } from "../../workers/edge-gateway/src/index.ts";
import { buildKeyboardNavXlsx, buildSparseWorkloadXlsx } from "./fixtures/generate-sparse.ts";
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

async function closeDoc(page: Page) {
  await page.locator("#btnCloseDoc").click();
  await page.locator("#btnOpenTop:focus").waitFor();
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
      const savedXlsx = await downloadClick(page, "#sheetExportXlsx");
      assert.equal(savedXlsx.subarray(0, 2).toString("latin1"), "PK");
      await closeDoc(page);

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
      await closeDoc(page);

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
      await closeDoc(page);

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
      await crash.page.locator("#grid-cell-r0-c1").click();
      await crash.page.locator("#sheetFormulaInput").fill("بعد التعديل");
      await crash.page.locator("#sheetFormulaInput").press("Enter");
      await crash.page.waitForFunction(
        () => document.querySelector("#grid-cell-r0-c1")?.textContent === "بعد التعديل",
      );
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
