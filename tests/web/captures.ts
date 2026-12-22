/**
 * Capture full-window (1440x900) screenshots of the staged Maktab web shell in Chromium
 * across Arabic & English and dark & light themes:
 * - Launcher (home)
 * - Nosos (bilingual DOCX)
 * - Jadawel (RTL frozen sheet)
 * - Shara2e7 editor + Presenter console + isolated Audience window
 * - Rosoom (bilingual approval workflow .drawio)
 * - Wathaeq (PDF viewer with search)
 *
 * Note: Search across shared documents and the Templates Gallery live in the authenticated
 * regional workspace services (S06-03) and are not mounted as anonymous shell routes yet,
 * so they are skipped here until wired into the web shell.
 */

import assert from "node:assert/strict";
import { mkdirSync, readFileSync, readdirSync } from "node:fs";
import { once } from "node:events";
import { createServer } from "node:http";
import { join } from "node:path";
import { gzipSync } from "node:zlib";
import { chromium, type Page } from "playwright";
import { CANONICAL_HOST, handleRequest } from "../../workers/edge-gateway/src/index.ts";

const publicDir = "workers/edge-gateway/public";
const outDir = process.argv[2] ?? "web-captures";
mkdirSync(outDir, { recursive: true });

function desktopSample(name: string): Buffer {
  return readFileSync(new URL("./fixtures/desktop/" + name, import.meta.url));
}

function samplePdf(): Buffer {
  const lines = [
    "BT /F1 20 Tf 72 740 Td (Supply Agreement - Laboratory Equipment) Tj ET",
    "BT /F1 12 Tf 72 708 Td (Reference: LAB / 2026-084   Date: 18/11/2026) Tj ET",
    "BT /F1 12 Tf 72 672 Td (Supplier: Madar Al-Ayina Scientific Supply) Tj ET",
    "BT /F1 12 Tf 72 652 Td (Buyer: Rawafid Research Laboratory Center) Tj ET",
    "BT /F1 12 Tf 72 612 Td (Item 1: Binocular Optical Microscope   Qty 6   Total: 19,200 SAR) Tj ET",
    "BT /F1 12 Tf 72 590 Td (Item 2: Benchtop Centrifuge            Qty 2   Total:  9,200 SAR) Tj ET",
    "BT /F1 12 Tf 72 568 Td (Item 3: Analytical Balance             Qty 4   Total:  7,400 SAR) Tj ET",
    "BT /F1 13 Tf 72 532 Td (Contract Total including installation: 35,800 SAR) Tj ET",
    "BT /F1 11 Tf 72 492 Td (Payment: 50 percent on signing, balance after calibration report.) Tj ET",
    "BT /F1 11 Tf 72 472 Td (Warranty: 12 months replacement for defective instruments.) Tj ET",
  ].join("\n");
  const stream = Buffer.from(lines, "latin1");
  const objs = [
    "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
    "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
    "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\nendobj\n",
    "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n",
    `5 0 obj\n<< /Length ${stream.length} >>\nstream\n${lines}\nendstream\nendobj\n`,
  ];
  let out = "%PDF-1.4\n";
  const offs: number[] = [];
  for (const o of objs) {
    offs.push(Buffer.byteLength(out, "latin1"));
    out += o;
  }
  const xref = Buffer.byteLength(out, "latin1");
  out += `xref\n0 ${objs.length + 1}\n0000000000 65535 f \n`;
  for (const off of offs) out += `${String(off).padStart(10, "0")} 00000 n \n`;
  out += `trailer\n<< /Size ${objs.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return Buffer.from(out, "latin1");
}

// Inventory of the original shell, formatting and diagram commands. A disabled
// command stays visible while its document/selection precondition is unmet.
const commands = {
  shell: "suiteSwitcher btnOpenTop btnSaveTop btnKeepTop commandField themeToggle langToggle",
  jadawel: "sheetNameBox sheetZoomOut sheetZoomInput sheetZoomIn sheetRecalcBtn sheetUndoBtn " +
    "sheetRedoBtn sheetFillDownBtn btnSaveTop sheetExportCsv sheetFormulaInput sheetGridMode",
  shara2e7: "shara2e7PresentBtn shara2e7AddSlide shara2e7DuplicateSlide shara2e7ToggleHideSlide " +
    "shara2e7DeleteSlide shara2e7AddShape shara2e7NudgeRight shara2e7ResizeLarger shara2e7Rotate15 " +
    "shara2e7DeleteShape shara2e7Undo shara2e7Redo btnSaveTop shara2e7ShapeText " +
    "shara2e7ShapeApply shara2e7NotesInput shara2e7NotesApply",
  nosos: "richBold richItalic richUnderline richClear richUndo richRedo btnCloseDoc btnSaveTop",
  rosoom: "rosoomAddRect rosoomAddRounded rosoomAddEllipse rosoomAddDiamond rosoomAddText " +
    "rosoomConnectBtn rosoomNudgeUp rosoomNudgeDown rosoomNudgeLeft rosoomNudgeRight " +
    "rosoomResizeLarger rosoomResizeSmaller rosoomRotate15 rosoomBringFront rosoomSendBack " +
    "rosoomDelete rosoomUndo rosoomRedo rosoomExportSvg rosoomLabelInput " +
    "rosoomLabelApply rosoomZoomOut rosoomZoomLevel rosoomZoomIn rosoomFitPage btnCloseDoc btnSaveTop",
};

async function checkCommands(page: Page, app: keyof typeof commands) {
  for (const id of commands[app].split(" ")) {
    const control = page.locator("#" + id);
    assert.ok(await control.isVisible(), id);
    if (await control.isEnabled()) await control.click({ trial: true, timeout: 3000 });
  }
  assert.equal(await page.locator(".region-item, .region-list").count(), 0);
  if (app !== "shell") assert.equal(await page.locator(".app-grid").isVisible(), false);
}

async function setLang(page: Page, lang: "ar" | "en") {
  if ((await page.evaluate(() => document.documentElement.lang)) !== lang) {
    await page.locator(`#langToggle[data-lang="${lang}"]`).click();
    await page.waitForFunction(l => document.documentElement.lang === l, lang, { timeout: 20_000 });
  }
}

async function setTheme(page: Page, theme: "dark" | "light") {
  if ((await page.evaluate(() => document.documentElement.getAttribute("data-theme"))) !== theme) {
    await page.locator("#themeToggle").click();
    await page.waitForFunction(t => document.documentElement.getAttribute("data-theme") === t, theme, { timeout: 10_000 });
  }
}

async function closeIfOpen(page: Page) {
  const close = page.locator("#btnCloseDoc");
  if (await close.isVisible().catch(() => false)) {
    await close.click();
    const discard = page.locator("#btnDiscardClose");
    if (await discard.isVisible().catch(() => false)) await discard.click();
    await page.locator("#btnOpenMain").waitFor({ timeout: 15_000 });
  }
}

// The comparison page is isolated from the app. Only the two test PNGs enter it.
// Both images keep their original pixels, with the approved reference on the left.
async function comparisons(page: Page, tag: string, theme: string) {
  const folder = new URL("./fixtures/approved/", import.meta.url);
  for (const name of readdirSync(folder).filter(file => file.endsWith(`-${theme}.png`))) {
    const app = name.split("-")[0];
    const approved = readFileSync(new URL(name, folder));
    const web = readFileSync(join(outDir, `web-${app}-${tag}.png`));
    const png = (b: Buffer) => `<img src="data:image/png;base64,${b.toString("base64")}">`;
    await page.setContent(`<body style="margin:0;background:#555;display:flex;align-items:flex-start;gap:12px">
      ${png(approved)}${png(web)}</body>`);
    await page.evaluate(() => Promise.all(Array.from(document.images, image => image.decode())));
    await page.screenshot({ path: join(outDir, `compare-${app}-${tag}.png`), fullPage: true, scale: "css" });
  }
}

async function main() {
  const server = createServer(async (req, res) => {
    const response = await handleRequest(new Request("https://" + CANONICAL_HOST + req.url, { method: req.method }), {
      ASSETS: {
        async fetch(request) {
          const asset = new URL(request.url).pathname;
          const raw = readFileSync(join(publicDir, asset));
          if (asset.endsWith(".woff2") || asset.endsWith(".bin")) return new Response(raw);
          return new Response(gzipSync(raw, { level: 9 }), { headers: { "content-encoding": "gzip" } });
        },
      },
    });
    const body = Buffer.from(await response.arrayBuffer());
    res.writeHead(response.status, Object.fromEntries(response.headers));
    res.end(body);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const addr = server.address();
  if (!addr || typeof addr === "string") throw new Error("Failed to bind server");
  const origin = `http://127.0.0.1:${addr.port}`;

  const browser = await chromium.launch({ headless: true });
  const pdfBytes = samplePdf();

  try {
    for (const lang of ["ar", "en"] as const) {
      for (const theme of ["dark", "light"] as const) {
        const context = await browser.newContext({
          locale: lang === "ar" ? "ar-SA" : "en-US",
          viewport: { width: 1440, height: 900 },
          deviceScaleFactor: 2,
          reducedMotion: "reduce",
        });
        const page = await context.newPage();
        await page.goto(origin);
        await page.locator("#btnOpenMain").waitFor({ timeout: 20_000 });
        await page.evaluate(() => document.fonts.ready);
        await setLang(page, lang);
        await setTheme(page, theme);
        await page.waitForTimeout(250);

        const tag = `${lang}-${theme}`;

        // 1. Launcher
        await checkCommands(page, "shell");
        await page.screenshot({ path: join(outDir, `web-launcher-${tag}.png`) });

        if (tag === "en-dark") {
          for (const app of ["wathaeq", "jadawel", "sign"]) {
            await page.locator(`.app-card[data-app="${app}"]`).click();
            await page.locator("#editorView.active").waitFor();
            assert.equal(await page.locator("header.titlebar").getAttribute("data-suite"), app === "sign" ? "wathaeq" : app);
            await closeIfOpen(page);
          }
        }

        // 2. Nosos DOCX
        await page.locator("#fileInput").setInputFiles({
          name: lang === "ar" ? "دار-الخزف.docx" : "Loom-Yard.docx",
          mimeType: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
          buffer: desktopSample(lang === "ar" ? "دار الخزف.docx" : "Loom Yard.docx"),
        });
        await page.locator("#richToolbar").waitFor({ timeout: 20_000 });
        await checkCommands(page, "nosos");
        assert.equal(await page.locator(".document-outline").getAttribute("aria-labelledby"), "outlineTitle");
        if (theme === "dark") {
          assert.equal(await page.locator("#enginePanel").getAttribute("data-paper"), "white");
          await page.keyboard.press("Control+Shift+9");
          await page.locator('[data-paper="graphite"]').waitFor();
          await page.emulateMedia({ media: "print" });
          assert.equal(await page.locator("#engineCanvas").evaluate(el => getComputedStyle(el).filter), "none");
          assert.notEqual(await page.locator("#caretOverlay").evaluate(el => getComputedStyle(el).backgroundColor), "rgb(48, 52, 59)");
          await page.emulateMedia({ media: "screen" });
        }
        await page.mouse.move(0, 0);
        await page.waitForTimeout(700);
        await page.screenshot({ path: join(outDir, `web-nosos-${tag}.png`) });
        await closeIfOpen(page);

        // 3. Jadawel XLSX
        await page.locator("#fileInput").setInputFiles({
          name: lang === "ar" ? "مبيعات الفروع.xlsx" : "Branch sales.xlsx",
          mimeType: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
          buffer: desktopSample(`sales-${tag}.xlsx`),
        });
        await page.locator("#jadawelWorkspace").waitFor({ timeout: 20_000 });
        await page.waitForTimeout(700);
        await checkCommands(page, "jadawel");
        await page.locator("#sheetZoomInput").fill("80%");
        await page.locator("#sheetZoomInput").press("Enter");
        await page.locator('#jadawelWorkspace[data-sheet-zoom="80"]').waitFor();
        await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor();
        await page.waitForTimeout(600);
        await page.mouse.move(0, 0);
        await page.screenshot({ path: join(outDir, `web-jadawel-${tag}.png`) });
        await closeIfOpen(page);

        // 4. Shara2e7 Editor + Presenter
        await page.locator("#fileInput").setInputFiles({
          name: lang === "ar" ? "مرافئ.pptx" : "Tideline.pptx",
          mimeType: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
          buffer: desktopSample((lang === "ar" ? "مرافئ" : "Tideline") + (theme === "light" ? "-light" : "") + ".pptx"),
        });
        await page.locator("#shara2e7BeginEdit").waitFor({ timeout: 20_000 });
        await page.locator("#shara2e7BeginEdit").click();
        await page.locator("#shara2e7SlideList").waitFor({ timeout: 15_000 });
        await page.waitForFunction(() => {
          const thumbs = document.querySelectorAll<HTMLCanvasElement>(".slide-thumb-canvas");
          return thumbs.length === 6 && Array.from(thumbs).every(canvas => {
            const ctx = canvas.getContext("2d");
            if (!ctx) return false;
            const pixels = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
            return new Set(new Uint32Array(pixels.buffer)).size > 1;
          });
        });
        await checkCommands(page, "shara2e7");
        for (const id of ["shara2e7AddSlide", "shara2e7AddShape", "shara2e7PresentBtn"]) {
          assert.ok(await page.locator("#" + id).evaluate(el => el.scrollHeight <= el.clientHeight + 1), id);
        }
        await page.mouse.move(0, 0);
        await page.screenshot({ path: join(outDir, `web-shara2e7-${tag}.png`) });

        const popupPromise = context.waitForEvent("page", { timeout: 10_000 }).catch(() => null);
        await page.locator("#shara2e7PresentBtn").click();
        await page.locator("#presenterConsole").waitFor({ timeout: 15_000 });
        await page.waitForTimeout(600);
        await page.screenshot({ path: join(outDir, `web-presenter-${tag}.png`) });
        const popup = await popupPromise;
        if (popup) {
          await popup.setViewportSize({ width: 1440, height: 900 });
          await popup.waitForTimeout(400);
          await popup.screenshot({ path: join(outDir, `web-audience-${tag}.png`) });
          await popup.close();
        }
        await page.keyboard.press("Escape");
        await page.waitForTimeout(200);
        await closeIfOpen(page);

        // 5. Rosoom .drawio
        await page.locator("#fileInput").setInputFiles({
          name: lang === "ar" ? "اعتماد-العقود.drawio" : "contract-approval.drawio",
          mimeType: "application/vnd.jgraph.mxfile",
          buffer: desktopSample((lang === "ar" ? "اعتماد_العقود" : "Contract_approval") + (theme === "dark" ? "-dark" : "") + ".drawio"),
        });
        await page.locator("#rosoomEditor").waitFor({ timeout: 20_000 });
        await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor({ timeout: 20_000 });
        await page.waitForTimeout(700);
        await checkCommands(page, "rosoom");
        assert.equal(await page.locator("#diagramProperties").getAttribute("aria-labelledby"), "propTitle");
        for (const media of ["print", "screen"] as const) {
          await page.emulateMedia({ media });
          assert.equal(await page.locator("#engineCanvas").evaluate(el => getComputedStyle(el).filter), "none");
        }
        await page.locator("#btnKeepTop").click();
        await page.locator("#pdfViewport:focus").waitFor();
        await page.locator("#rosoomFitPage").click();
        await page.mouse.move(0, 0);
        await page.waitForTimeout(350);
        await page.screenshot({ path: join(outDir, `web-rosoom-${tag}.png`) });
        await closeIfOpen(page);

        // 6. Wathaeq PDF
        await page.locator("#fileInput").setInputFiles({
          name: "supply-contract.pdf",
          mimeType: "application/pdf",
          buffer: pdfBytes,
        });
        await page.locator('#wathaeqViewer:not([data-pdf-tiles="0"])').waitFor({ timeout: 20_000 });
        await page.waitForTimeout(700);
        await page.screenshot({ path: join(outDir, `web-wathaeq-${tag}.png`) });
        await closeIfOpen(page);

        await comparisons(await context.newPage(), tag, theme);
        await context.close();
      }
    }
  } finally {
    await browser.close();
    server.close();
  }
  console.log(`Captured web screenshots in ${outDir}`);
}

main().catch(err => {
  console.error(err);
  process.exit(1);
});
