/** Save contracts shared by the editor matrix and PDF permission fixtures. */
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import type { Browser, Page } from "playwright";
import { locales, open, setLang } from "./nosos-kit.ts";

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
  assert.equal(file.suggestedFilename(), row.name);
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
  const rows: Case[] = [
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
        if (row.edit) {
          await row.edit(page);
          await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
        }
        await checkSave(page, row, lang);
      } catch (cause) {
        throw new Error([lang, row.name, row.app ? "new" : "opened", row.edit ? "edited" : "original"].join(" "), { cause });
      } finally {
        await page.context().close();
      }
    }
  }
}
