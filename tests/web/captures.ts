/**
 * Capture full-window (1440x900) screenshots of the staged Maktab web shell in Chromium
 * across Arabic & English and dark & light themes:
 * - Launcher (home)
 * - Nosos (bilingual DOCX)
 * - Jadawel (desktop branch sales workbooks)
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
import { holdAndMove } from "./drag-kit.ts";
import { nextSlideIsShown } from "./scene-kit.ts";

const publicDir = "workers/edge-gateway/public";
const outDir = process.argv[2] ?? "web-captures";
mkdirSync(outDir, { recursive: true });

function desktopSample(name: string): Buffer {
  return readFileSync(new URL("./fixtures/desktop/" + name, import.meta.url));
}

// Inventory of shell and editor commands. A disabled
// command stays visible while its document/selection precondition is unmet.
const commands = {
  wathaeq: "pdfPrevPage pdfPageInput pdfNextPage pdfZoomOut pdfZoomIn pdfRotateView pdfSearchInput " +
    "pdfSearchPrev pdfSearchNext pdfUndo pdfRedo btnSaveTop pdfReadingToggle",
  shell: "suiteSwitcher btnOpenTop btnSaveTop btnKeepTop commandField themeToggle langToggle",
  jadawel: "sheetNameBox sheetZoomOut sheetZoomInput sheetZoomIn sheetRecalcBtn sheetUndoBtn " +
    "sheetRedoBtn sheetFillDownBtn sheetTableBtn btnSaveTop sheetExportCsv sheetFormulaInput sheetGridMode",
  shara2e7: "shara2e7PresentBtn shara2e7AddSlide shara2e7DuplicateSlide shara2e7ToggleHideSlide " +
    "shara2e7DeleteSlide shara2e7AddShape shara2e7NudgeRight shara2e7ResizeLarger shara2e7Rotate15 " +
    "shara2e7DeleteShape shara2e7Undo shara2e7Redo btnSaveTop shara2e7EditText " +
    "shara2e7NotesInput shapeSizeSmaller shapeSize shapeSizeLarger shapeBold shapeItalic shapeUnderline " +
    "shapeFont shapeArabicFont shapeTextColor shapeAlignLeft shapeAlignCenter shapeAlignRight shapeJustify " +
    "shapeFill shapeNoFill shapeOutline shapeNoOutline shapeLineWidth",
  nosos: "richBold richItalic richUnderline richClear richNormal richHeading1 richHeading2 richHeading3 " +
    "richAlignStart richAlignCenter richAlignEnd richJustify richLtr richRtl richBullets richNumbers richUndo richRedo btnCloseDoc btnSaveTop",
  rosoom: "rosoomAddRect rosoomAddRounded rosoomAddEllipse rosoomAddDiamond rosoomAddText " +
    "rosoomConnectBtn rosoomNudgeUp rosoomNudgeDown rosoomNudgeLeft rosoomNudgeRight " +
    "rosoomResizeLarger rosoomResizeSmaller rosoomRotate15 rosoomBringFront rosoomSendBack " +
    "rosoomDelete rosoomUndo rosoomRedo rosoomExportSvg rosoomEditText " +
    "rosoomSelectSeveral shapeSizeSmaller shapeSize shapeSizeLarger shapeBold shapeItalic shapeUnderline " +
    "shapeFont shapeAlignLeft shapeAlignCenter shapeAlignRight shapeJustify " +
    "shapeTextColor shapeAutoColor shapeFill shapeNoFill shapeOutline shapeNoOutline shapeLineWidth shapeDashed " +
    "rosoomZoomOut rosoomZoomLevel rosoomZoomIn rosoomFitPage btnCloseDoc btnSaveTop",
};

/** The document while it is typed in, with a selection, in a table and while a word is composed. */
async function captureNososTyping(page: Page, lang: "en" | "ar", tag: string) {
  const area = page.locator("#caretOverlay");
  const settled = async () => {
    await page.locator('#caretOverlay[aria-busy="false"]').waitFor();
    await page.waitForTimeout(400);
  };
  const shot = async (what: string) => {
    await settled();
    await page.screenshot({ path: join(outDir, `web-nosos-${what}-${tag}.png`) });
  };
  const press = async (key: string, times = 1) => {
    for (let index = 0; index < times; index++) {
      await page.keyboard.press(key);
      await page.locator('#caretOverlay[aria-busy="false"]').waitFor();
    }
  };
  await area.focus();
  await settled();
  // In the middle of the text, where it flows on to the next line.
  await press("ArrowDown", 3);
  await press("End");
  await page.keyboard.type(lang === "ar" ? " نكتب هنا في السطر نفسه، Maktab 12" : " and typed right here, in the line itself");
  await shot("typing");
  await press("ArrowUp", 2);
  await press("Home");
  await press("Shift+ArrowDown", 4);
  await shot("selection");
  await press("ArrowDown");
  for (let index = 0; index < 60 && await area.getAttribute("data-cell") === null; index++) await press("ArrowDown");
  assert.notEqual(await area.getAttribute("data-cell"), null, "the sample has a table");
  await press("End");
  await page.keyboard.type(lang === "ar" ? " جديد" : " new");
  await shot("cell");
  await area.evaluate((el: HTMLTextAreaElement, word) => {
    el.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true, data: "" }));
    el.value += word;
    el.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertCompositionText", isComposing: true }));
  }, lang === "ar" ? " كتاب" : " word");
  await page.waitForTimeout(400);
  await shot("composition");
  await area.evaluate(el => el.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: "" })));
  await settled();
}

async function checkCommands(page: Page, app: keyof typeof commands) {
  for (const id of commands[app].split(" ")) {
    const control = page.locator("#" + id);
    assert.ok(await control.isVisible(), id);
    if (await control.isEnabled()) await control.click({ trial: true, timeout: 3000 });
  }
  assert.equal(await page.locator(".region-item, .region-list").count(), 0);
  if (app !== "shell") assert.equal(await page.locator(".app-grid").isVisible(), false);
}

/** Type at the end of the selected shape's text and capture it with the caret in it. */
async function captureTyping(page: Page, words: string, name: string) {
  await page.locator("#pdfViewport").focus();
  await page.keyboard.press("F2");
  await page.locator("#sceneText:focus").waitFor();
  await page.locator('.scene-text[style*="opacity: 1"]').waitFor();
  await page.keyboard.type(" " + words);
  await page.waitForTimeout(700);
  // The caret does not blink out of the picture.
  await page.screenshot({ path: join(outDir, name), caret: "initial" });
  await page.keyboard.press("Escape");
  await page.locator("#sceneText").waitFor({ state: "hidden" });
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
    // A changed document asks first; any other closes at once.
    const discard = '[role="alertdialog"][aria-labelledby="dirtyTitle"] .btn-primary';
    await page.locator(`${discard}:visible, #btnOpenMain:visible`).first().waitFor({ timeout: 15_000 });
    if (await page.locator(discard).count()) await page.locator(discard).click();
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
        for (const app of ["nosos", "jadawel", "shara2e7", "rosoom", "wathaeq"]) {
          await page.locator(`.app-card[data-app="${app}"]`).click({ trial: true });
        }
        // Signing does not work in the browser yet, so nothing offers it.
        assert.equal(await page.locator(".app-card").count(), 5);
        assert.ok(await page.locator("#previewNote").isVisible());
        await page.mouse.move(0, 0);
        await page.screenshot({ path: join(outDir, `web-launcher-${tag}.png`) });

        if (tag === "en-dark") {
          for (const app of ["wathaeq", "jadawel"]) {
            await page.locator(`.app-card[data-app="${app}"]`).click();
            await page.locator("#editorView.active").waitFor();
            assert.equal(await page.locator("header.titlebar").getAttribute("data-suite"), app);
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
        await captureNososTyping(page, lang, tag);
        await closeIfOpen(page);
        // On a phone the page is fitted, and larger after the button.
        await page.setViewportSize({ width: 390, height: 844 });
        await page.evaluate(() => {
          const media = window.matchMedia.bind(window);
          (window as unknown as { media: typeof media }).media = media;
          window.matchMedia = query => query === "(pointer: coarse)" ? { matches: true } as MediaQueryList : media(query);
        });
        await page.locator("#fileInput").setInputFiles({
          name: lang === "ar" ? "دار-الخزف.docx" : "Loom-Yard.docx",
          mimeType: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
          buffer: desktopSample(lang === "ar" ? "دار الخزف.docx" : "Loom Yard.docx"),
        });
        await page.locator('#pdfViewport[data-fits="fitted"]').waitFor({ timeout: 20_000 });
        await page.waitForTimeout(700);
        await page.screenshot({ path: join(outDir, `phone-nosos-${tag}.png`) });
        await page.locator("#richZoom").click();
        await page.locator('#pdfViewport[data-fits="zoomed"]').waitFor();
        await page.mouse.move(0, 0);
        await page.waitForTimeout(700);
        await page.screenshot({ path: join(outDir, `phone-nosos-larger-${tag}.png`) });
        // With a caret it gets larger around that.
        await page.locator("#richZoom").click();
        await page.locator('#pdfViewport[data-fits="fitted"]').waitFor();
        const paper = (await page.locator("#pdfViewport").boundingBox())!;
        await page.mouse.click(paper.x + paper.width / 2, paper.y + paper.height / 2);
        await page.locator("#caretOverlay:focus[data-block]").waitFor();
        await page.waitForTimeout(700);
        await page.locator("#richZoom").click();
        await page.locator('#pdfViewport[data-fits="zoomed"]').waitFor();
        await page.mouse.move(0, 0);
        await page.waitForTimeout(700);
        await page.screenshot({ path: join(outDir, `phone-nosos-larger-caret-${tag}.png`) });
        await closeIfOpen(page);
        await page.evaluate(() => {
          window.matchMedia = (window as unknown as { media: typeof window.matchMedia }).media;
        });
        await page.setViewportSize({ width: 1440, height: 900 });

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
        if (theme === "light") {
          // On a phone, with the notice about saved results above the sheet.
          await page.setViewportSize({ width: 390, height: 844 });
          await page.locator("#sheetCacheOnlyBanner").waitFor();
          await page.waitForTimeout(700);
          await page.screenshot({ path: join(outDir, `phone-jadawel-${lang}.png`) });
          await page.setViewportSize({ width: 1440, height: 900 });
        }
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

        await page.locator("#slideObjectsTitle").press("Enter");
        // A shape without text is listed by what it is: take the first that has text.
        await page.locator("#shara2e7ShapeList li:not([data-no-text]) button").first().click();
        await page.locator("#shara2e7EditText:enabled").waitFor();
        // The look of the selected shape, with a font this page does not draw.
        const font = await page.locator("#shapeFont").inputValue();
        await page.locator("#shapeFont").selectOption("Georgia");
        await page.locator("#shapeFontNote:visible").waitFor();
        await page.screenshot({ path: join(outDir, `web-shara2e7-look-${tag}.png`) });
        await page.locator("#shara2e7Undo:enabled").click();
        await page.waitForFunction(
          was => document.querySelector<HTMLSelectElement>("#shapeFont")?.value === was, font);
        await captureTyping(page, lang === "ar" ? "نكتب هنا" : "typed here", `web-shara2e7-typing-${tag}.png`);
        // The pictures after this one show the deck as it was opened.
        await page.locator("#shara2e7Undo:enabled").click();

        const popupPromise = context.waitForEvent("page", { timeout: 10_000 }).catch(() => null);
        await page.locator("#shara2e7PresentBtn").click();
        await page.locator("#presenterConsole").waitFor({ timeout: 15_000 });
        await nextSlideIsShown(page);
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
        await page.waitForFunction(() => {
          const c = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
          const ctx = c.getContext("2d")!;
          return [[0,0],[0,c.height-1],[c.width-1,0],[c.width-1,c.height-1]]
            .every(([x,y]) => ctx.getImageData(x,y,1,1).data[3] === 0);
        });
        await page.screenshot({ path: join(outDir, `web-rosoom-${tag}.png`) });
        // The look of a connector, then of a shape, also on a narrow screen.
        await page.locator('#rosoomOutlineList [data-target-kind="edge"] button').first().click();
        await page.locator("#shapeDashed:enabled").waitFor();
        await page.screenshot({ path: join(outDir, `web-rosoom-line-${tag}.png`) });
        await page.locator('#rosoomOutlineList [data-target-kind="node"] button').first().click();
        await page.locator("#shapeFill:enabled").waitFor();
        await page.screenshot({ path: join(outDir, `web-rosoom-look-${tag}.png`) });
        const wide = page.viewportSize()!;
        await page.setViewportSize({ width: 390, height: 844 });
        await page.waitForTimeout(500);
        await page.screenshot({ path: join(outDir, `web-rosoom-look-390-${tag}.png`) });
        await page.setViewportSize(wide);
        // A shape on its way with its connectors, and a new connector that has reached nothing.
        await page.waitForTimeout(500);
        await page.locator('#rosoomOutlineList [data-target-kind="node"] button').nth(1).click();
        for (const [handle, by, what] of [
          ["#rosoomSelectionOverlay", [70, 110], "drag"],
          ["#rosoomPortEast", [120, 90], "connect"],
        ] as const) {
          await page.locator(handle).waitFor();
          await holdAndMove(page, handle, [by[0], by[1]]);
          await page.waitForTimeout(700);
          await page.screenshot({ path: join(outDir, `web-rosoom-${what}-${tag}.png`) });
          await page.keyboard.press("Escape");
          await page.mouse.up();
        }
        // The same connector once it is on a shape.
        const all = page.locator('#rosoomOutlineList [data-target-kind="node"] button');
        await all.last().click();
        const last = (await page.locator("#rosoomSelectionOverlay").boundingBox())!;
        await all.nth(1).click();
        const port = (await page.locator("#rosoomPortEast").boundingBox())!;
        await holdAndMove(page, "#rosoomPortEast", [
          last.x + last.width / 2 - port.x - port.width / 2, last.y + 4 - port.y - port.height / 2,
        ]);
        await page.mouse.up();
        await page.waitForTimeout(700);
        await page.screenshot({ path: join(outDir, `web-rosoom-connected-${tag}.png`) });
        await page.locator("#rosoomUndo:enabled").click();
        await page.locator('#rosoomOutlineList [data-target-kind="node"] button').first().click();
        await page.locator('#rosoomOutlineList [data-target-kind="node"] button[aria-pressed="true"]').first().waitFor();
        await page.waitForTimeout(350);
        // Two shapes at once, of which one is bold.
        const shapes = page.locator('#rosoomOutlineList [data-target-kind="node"] button');
        const isBold = () => page.locator("#shapeBold").getAttribute("aria-pressed");
        const first = await isBold();
        await shapes.nth(1).click();
        await page.locator("#shapeBold:enabled").waitFor();
        const alike = await isBold() === first;
        if (alike) {
          await page.locator("#shapeBold").click();
          await page.locator(`#shapeBold:not([aria-pressed="${first}"])`).waitFor();
        }
        await shapes.first().click({ modifiers: ["Shift"] });
        await page.locator('#shapeBold[aria-pressed="mixed"]').waitFor();
        await page.locator(".scene-also-frame").waitFor();
        await page.mouse.move(0, 0);
        await page.waitForTimeout(500);
        await page.screenshot({ path: join(outDir, `web-rosoom-several-${tag}.png`) });
        if (alike) {
          await page.locator("#rosoomUndo:enabled").click();
          await page.locator(`#shapeBold[aria-pressed="${first}"]`).waitFor();
        }
        await shapes.first().click();
        // The handles of a connector, a bend being made, and an end on its way to a shape.
        const line = page.locator('#rosoomOutlineList [data-target-kind="edge"] button').first();
        const showEnds = async () => {
          await line.click();
          await page.locator("#rosoomLine[data-line-rev]").waitFor({ state: "attached" });
        };
        const middle = async (selector: string) => {
          const box = (await page.locator(selector).first().boundingBox())!;
          return [box.x + box.width / 2, box.y + box.height / 2] as [number, number];
        };
        // A shape that neither end is on.
        await showEnds();
        const ends = (await page.locator("#rosoomLine button").evaluateAll(all => all.map(el => el.getAttribute("aria-label")))).join();
        const names = (await shapes.allTextContents()).map(name => name.trim());
        await shapes.nth(Math.max(names.findLastIndex(name => name && !ends.includes(name)), 0)).click();
        const goal = (await page.locator("#rosoomSelectionOverlay").boundingBox())!;
        await showEnds();
        await page.mouse.move(0, 0);
        await page.waitForTimeout(500);
        await page.screenshot({ path: join(outDir, `web-rosoom-ends-${tag}.png`) });
        const bend = await middle('#rosoomLine button:not([data-look="attached"], [data-look="free"], [hidden])');
        const end = await middle('#rosoomLine [data-line-part="end"]');
        for (const [from, to, what] of [
          [bend, [bend[0] + 45, bend[1] + 60], "bend"],
          [end, [goal.x + goal.width - 3, goal.y + goal.height / 2], "reconnect"],
        ] as const) {
          await page.mouse.move(from[0], from[1]);
          await page.mouse.down();
          await page.mouse.move(to[0], to[1], { steps: 6 });
          await page.waitForTimeout(700);
          await page.screenshot({ path: join(outDir, `web-rosoom-${what}-${tag}.png`) });
          await page.keyboard.press("Escape");
          await page.mouse.up();
        }
        await shapes.first().click();
        await captureTyping(page, lang === "ar" ? "نكتب هنا" : "typed here", `web-rosoom-typing-${tag}.png`);
        await closeIfOpen(page);

        // The same diagram on the other page: dark in the light look, light in the dark one.
        await page.locator("#fileInput").setInputFiles({
          name: "page.drawio",
          mimeType: "application/vnd.jgraph.mxfile",
          buffer: desktopSample((lang === "ar" ? "اعتماد_العقود" : "Contract_approval") + (theme === "dark" ? "" : "-dark") + ".drawio"),
        });
        await page.locator("#rosoomEditor").waitFor({ timeout: 20_000 });
        await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor({ timeout: 20_000 });
        await page.locator("#rosoomFitPage").click();
        await page.mouse.move(0, 0);
        await page.waitForTimeout(700);
        await page.screenshot({ path: join(outDir, `web-rosoom-other-page-${tag}.png`) });
        await closeIfOpen(page);

        // 6. Wathaeq PDF
        await page.locator("#fileInput").setInputFiles({
          name: lang === "ar" ? "اتفاقية التوريد.pdf" : "Supply agreement.pdf",
          mimeType: "application/pdf",
          buffer: desktopSample(`agreement-${lang}.pdf`),
        });
        await page.locator('#wathaeqViewer:not([data-pdf-tiles="0"])').waitFor({ timeout: 20_000 });
        await page.waitForTimeout(700);
        await checkCommands(page, "wathaeq");
        await page.locator("#pdfOrganizerList .active canvas[data-painted]").waitFor();
        assert.ok(await page.locator("#pdfToolbar").evaluate(el => el.scrollWidth <= el.clientWidth + 1),
          "PDF toolbar should fit without scrolling");
        if (theme === "dark" && await page.locator("#enginePanel").getAttribute("data-paper") === "white") {
          await page.locator("#paperToggle").click();
        }
        await page.mouse.move(0, 0);
        await page.screenshot({ path: join(outDir, `web-wathaeq-${tag}.png`) });
        if (theme === "dark") {
          await page.emulateMedia({ media: "print" });
          for (const selector of ["#engineCanvas", ".pdf-thumbnail"]) {
            assert.equal(await page.locator(selector).first().evaluate(el => getComputedStyle(el).filter), "none");
          }
          await page.emulateMedia({ media: "screen" });
        }
        await page.locator("#pdfZoomIn").click();
        await page.locator("#pdfViewport.pdf-zoomed").waitFor();
        await page.mouse.move(0, 0);
        await page.waitForTimeout(700);
        await page.screenshot({ path: join(outDir, `web-wathaeq-zoom-${tag}.png`) });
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
