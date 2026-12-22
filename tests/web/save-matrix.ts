/** Save contracts shared by the editor matrix and PDF permission fixtures. */
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import type { Browser, Page } from "playwright";
import { locales, open, setLang, unzip, zip } from "./nosos-kit.ts";

interface Case {
  name: string;
  bytes?: Buffer;
  app?: string;
  ready: string;
  edit?: (page: Page) => Promise<void>;
  reason?: "binaryDraft" | "sheetExportRefused" | "excel";
  readOnly?: boolean;
}

const fixture = (name: string) => readFileSync(new URL("./fixtures/" + name, import.meta.url));

export async function checkSave(page: Page, row: Case, lang: "ar" | "en") {
  const s = locales[lang];
  const excel = row.reason === "excel";
  const disabled = !!row.reason && !excel;
  const button = page.locator("#btnSaveTop");
  await page.locator(disabled ? "#btnSaveTop:disabled" : "#btnSaveTop:enabled").waitFor();
  assert.equal(await button.getAttribute("aria-label"), s.saveCopy);
  assert.equal(await button.getAttribute("aria-describedby"), "tip-save-top");
  const description = await page.locator("#tip-save-top .tip-text").textContent();
  const chip = await page.locator("#modeChip").getAttribute("aria-label");
  if (row.reason) {
    if (excel) assert.match(chip!, /Excel.*\.xlsx/);
    else assert.equal(chip, s[row.reason]);
    assert.equal(description, s.saveCopy + " · " + chip);
  } else {
    assert.equal(description, s.saveCopy);
    assert.equal(chip, row.edit ? s.statusDirty : row.readOnly ? s.readOnly : s.localOnly);
  }
  const size = page.viewportSize()!;
  for (const width of [1201, 1440, 390]) {
    await page.setViewportSize({ width, height: 900 });
    const save = await button.boundingBox();
    const field = await page.locator("#commandField").boundingBox();
    assert.ok(save && save.x >= 0 && save.x + save.width <= width, "Save clipped at " + width);
    assert.ok(!field || save.x + save.width <= field.x || field.x + field.width <= save.x
      || save.y + save.height <= field.y || field.y + field.height <= save.y, "Save overlaps search at " + width);
  }
  await page.setViewportSize(size);
  if (disabled) {
    if (row.reason === "binaryDraft") assert.equal(await page.locator("#editorSurface:read-write").count(), 0);
    return;
  }
  let prompt = "";
  if (excel) {
    const downloads: string[] = [];
    const track = (file: { suggestedFilename(): string }) => downloads.push(file.suggestedFilename());
    page.on("download", track);
    page.once("dialog", async d => { prompt = d.message(); await d.dismiss(); });
    await button.click();
    assert.equal(prompt, chip);
    assert.deepEqual(downloads, []);
    page.off("download", track);
    prompt = "";
    page.once("dialog", async d => { prompt = d.message(); await d.accept(); });
  }
  const [file] = await Promise.all([page.waitForEvent("download"), button.click()]);
  if (excel) assert.equal(prompt, chip);
  assert.equal(file.suggestedFilename(), excel ? "book.xlsx" : row.name);
  const bytes = readFileSync(await file.path());
  if (row.bytes && !row.edit) assert.ok(bytes.equals(row.bytes), "original bytes changed");
  else if (row.bytes) assert.ok(bytes.length && !bytes.equals(row.bytes), "edit missing");
  else if (!row.name.endsWith(".csv")) assert.ok(bytes.length, "empty new file");
}

export async function saveMatrix(browser: Browser, origin: string) {
  const draw = fixture("ports.drawio");
  const svg = Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" width="100" height="80"><rect width="50" height="40"/></svg>');
  const addRect = async (page: Page) => page.locator("#rosoomAddRect").click();
  const text = Buffer.from("hello\r\n");
  const addSlide = async (page: Page) => {
    if (await page.locator("#shara2e7BeginEdit").isVisible()) await page.locator("#shara2e7BeginEdit").click();
    await page.locator("#shara2e7AddSlide").click();
  };
  const cell = async (page: Page) => {
    await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor();
    await page.locator("#sheetNameBox").fill("B2");
    await page.locator("#sheetNameBox").press("Enter");
    await page.locator('#jadawelWorkspace[data-sheet-active="B2"]').waitFor();
    await page.locator("#jadawelGrid").focus();
    await page.locator("#sheetFormulaInput").fill("321");
    await page.locator("#sheetFormulaInput").press("Enter");
  };
  const odf = (kind: string, body: string) => zip([
    ["mimetype", Buffer.from("application/vnd.oasis.opendocument." + kind)],
    ["styles.xml", Buffer.from("<document-styles/>")],
    ["content.xml", Buffer.from("<document-content><body>" + body + "</body></document-content>")],
  ]);
  const ods = odf("spreadsheet", '<spreadsheet><table name="Data"><table-row><table-cell value-type="float" value="1"><p>1</p></table-cell></table-row></table></spreadsheet>');
  const xlsx = fixture("rtl-frozen.xlsx");
  // A range exceeding the hyperlink budget marks the workbook as truncated.
  const parts = unzip(xlsx);
  const sheet = "xl/worksheets/sheet1.xml";
  parts.set(sheet, Buffer.from(parts.get(sheet)!.toString().replace("</worksheet>",
    '<hyperlinks><hyperlink ref="A10:A5010" location="A1"/></hyperlinks></worksheet>')));
  const truncated = zip([...parts]);
  const grid = "#jadawelWorkspace[data-sheet-active]";
  const deck = "#shara2e7Editor[data-deck-slides]:not([data-deck-slides='0'])";
  const rows: Case[] = [
    ...[undefined, async (page: Page) => {
      await page.locator("#pdfOrganizerList summary").first().click();
      await page.locator("#pdfOrganizerList .pdf-rotate-cw").first().click();
    }]
      .map(edit => ({ name: "agreement.pdf", bytes: fixture("desktop/agreement-en.pdf"),
        ready: '#wathaeqViewer:not([data-pdf-tiles="0"])', edit })),
    { name: "note.odt", bytes: odf("text", "<text><p>Notes</p></text>"), ready: "#editorView.active" },
    { name: "large.xlsx", bytes: truncated, ready: grid + '[data-sheet-truncated="true"]' },
    { name: "Sheet1.csv", app: "jadawel", ready: "#editorSurface" },
    ...[undefined, cell].flatMap(edit => [
      { name: "data.csv", bytes: Buffer.from("Item,Price\nBook,5\n"), ready: grid, edit },
      { name: "book.xlsx", bytes: xlsx, ready: grid, edit },
      { name: "book.ods", bytes: ods, ready: grid, edit, reason: edit ? "excel" as const : undefined },
    ]),
    ...[undefined, addSlide].flatMap(edit => [
      { name: "Deck.pptx", app: "shara2e7", ready: deck, edit },
      { name: "notes.pptx", bytes: fixture("desktop/Tideline.pptx"), ready: deck, edit },
    ]),
    ...[0, 14].map(depth => ({
      name: "slides.odp", ready: deck + '[data-deck-truncated="' + !!depth + '"]',
      bytes: odf("presentation", '<presentation><page name="One">' + "<g>".repeat(depth)
        + '<rect width="3cm" height="2cm"/>' + "</g>".repeat(depth) + "</page></presentation>"),
    })),
    ...["txt", "md"].flatMap(ext => [undefined, async (page: Page) => page.locator("#editorSurface").fill("edited")]
      .map(edit => ({ name: "notes." + ext, bytes: text, ready: "#editorSurface", edit }))),
    { name: "letter.docx", bytes: fixture("desktop/Loom Yard.docx"), ready: "#richToolbar" },
    { name: "Untitled.docx", app: "nosos", ready: "#richToolbar" },
    { name: "map.svg", bytes: svg, ready: "#rosoomEditor" },
    { name: "view.mktb", bytes: svg, ready: "#rosoomEditor" },
    ...["drawio", "mktb"].flatMap(ext => [undefined, addRect].map(edit =>
      ({ name: "map." + ext, bytes: draw, ready: '#rosoomEditor[data-rosoom-nodes="2"]', edit }))),
    { name: "Diagram.mktb", app: "rosoom", ready: "#rosoomAddRect" },
    { name: "Document.pdf", app: "wathaeq", ready: "#editorView.active", reason: "binaryDraft" },
  ];
  for (const row of rows) {
    row.readOnly = !row.edit && ["view.mktb", "map.svg", "large.xlsx", "slides.odp", "notes.pptx", "note.odt"].includes(row.name);
  }
  for (const lang of ["en", "ar"] as const) {
    for (const row of rows) {
      const { page } = await open(browser, origin);
      try {
        await setLang(page, lang);
        if (row.app) await page.locator('.app-card[data-app="' + row.app + '"]').click();
        else await page.locator("#fileInput").setInputFiles({
          name: row.name, mimeType: "application/octet-stream", buffer: row.bytes!,
        });
        await page.locator(row.ready).waitFor();
        if (/\.(?:odt|ods|xlsx|svg|mktb|csv)$/.test(row.name) && row.app !== "jadawel") {
          await page.locator('#enginePanel[data-engine-status="ready"]').waitFor();
        }
        if (row.name === "large.xlsx") assert.ok(!(await page.locator("#sheetFormulaInput").isEditable()));
        if (row.edit) {
          await row.edit(page);
          await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
        }
        await checkSave(page, row, lang);
      } catch (cause) {
        throw new Error([lang, row.name, row.app ? "new" : "opened", row.edit ? "edited" : "original"].join(" ") + ": " + String(cause), { cause });
      } finally {
        await page.context().close();
      }
    }
  }
}
