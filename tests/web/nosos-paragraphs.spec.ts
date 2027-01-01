/**
 * Headings, alignment, direction and lists, set from the toolbar of a document that is edited
 * on its page: what the buttons say, undo, a worker that starts again, and the saved file.
 * In all three engines, in English and in Arabic.
 */

import assert from "node:assert/strict";
import { test } from "node:test";
import { chromium, firefox, webkit, type Page } from "playwright";
import {
  at, closeDocument, documentXml, docx, locales, odt, open, openFile, overlay, paragraph, rev, revIs, rich, save,
  serve, setLang, table, trap, unzip,
} from "./nosos-kit.ts";

const buttons = [
  "richNormal", "richHeading1", "richHeading2", "richHeading3", "richAlignStart", "richAlignCenter", "richAlignEnd",
  "richJustify", "richLtr", "richRtl", "richBullets", "richNumbers",
];

/** The button says this of the selection: `true`, `false` or `mixed`. */
const says = (page: Page, id: string, value: string) => page.locator(`#${id}[aria-pressed="${value}"]`).waitFor();

/** Nothing is on its way, and the keyboard is in the text. */
const ready = (page: Page) => page.locator('#caretOverlay:focus[aria-busy="false"]').waitFor();

/** A paragraph of the mirror ends in this text, behind a number or bullet of its own. */
const listed = (page: Page, block: number, text: string, item: boolean) => page.waitForFunction(([id, text, item]) => {
  const now = document.querySelector(id as string)?.textContent ?? "";
  return now.endsWith(text as string) && (now !== text) === item;
}, ["#engine-node-" + block, text, item] as const);

const count = (xml: string, what: RegExp) => xml.match(what)?.length ?? 0;

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  for (const lang of ["en", "ar"] as const) {
    const rtl = lang === "ar";
    const word = rtl ? "كتاب" : "River";
    const strings = locales[lang];

    test(`${name} ${lang} the toolbar sets paragraphs, says what they have and keeps it in the file`, async t => {
      const { origin, state } = await serve(t);
      state.traps = ["maktab-trap-paragraphs"];
      const browser = await engine.launch();
      t.after(() => browser.close());
      const { page, log } = await open(browser, origin);
      await setLang(page, lang);
      const lines = [1, 2, 3].map(n => `${word} ${n}`);
      await openFile(page, "set.docx", docx(lines.map(line => paragraph(line, rtl)).join("")));
      await rich(page, { rev: "0", generation: "1" });
      await overlay(page).focus();
      await at(page, 0, lines[0]);

      // Each has a name of its own, which its tooltip says too.
      for (const id of buttons) {
        const button = page.getByRole("button", { name: strings[id], exact: true });
        assert.equal(await button.getAttribute("id"), id);
        assert.equal(await page.locator(`#tip-${id}`).textContent(), strings[id]);
      }
      const own = rtl ? "richRtl" : "richLtr";
      for (const id of buttons) await says(page, id, String(["richNormal", "richAlignStart", own].includes(id)));

      // One paragraph is a heading. The keyboard is back in the text, and it is said.
      await page.locator("#richHeading1").click();
      await revIs(page, 1);
      await says(page, "richHeading1", "true");
      await says(page, "richNormal", "false");
      await ready(page);
      await page.waitForFunction(text => document.querySelector("#richAnnounce")?.textContent?.includes(text), strings.richHeading1);

      // All of them are selected: some are headings, and none is in the middle.
      await page.keyboard.press("Control+a");
      await says(page, "richHeading1", "mixed");
      await says(page, "richNormal", "mixed");
      await says(page, "richAlignCenter", "false");
      await page.locator("#richAlignCenter").click();
      await revIs(page, 2);
      await says(page, "richAlignCenter", "true");
      await says(page, "richHeading1", "mixed");
      await ready(page);

      // With the keyboard: from the text to the toolbar, along it and back.
      await page.keyboard.press("F6");
      await page.locator("#richToolbar:focus").waitFor();
      await page.locator("#richBullets").focus();
      await page.keyboard.press(rtl ? "ArrowLeft" : "ArrowRight");
      await page.locator("#richNumbers:focus").waitFor();
      await page.keyboard.press("Enter");
      await revIs(page, 3);
      await says(page, "richNumbers", "true");
      await says(page, "richBullets", "false");
      await ready(page);
      for (const [block, line] of lines.entries()) await listed(page, block, line, true);

      // One step back and on again, with all of them selected still.
      await page.keyboard.press("Control+z");
      await revIs(page, 4);
      await says(page, "richNumbers", "false");
      await says(page, "richAlignCenter", "true");
      await says(page, "richHeading1", "mixed");
      await ready(page);
      for (const [block, line] of lines.entries()) await listed(page, block, line, false);
      await page.keyboard.press("Control+y");
      await revIs(page, 5);
      await says(page, "richNumbers", "true");
      await says(page, "richHeading1", "mixed");
      await ready(page);

      // The worker stops and starts again: all of it is done once more.
      await trap(page, "maktab-trap-paragraphs");
      await rich(page, { generation: "2", rev: "5" });
      await overlay(page).focus();
      await ready(page);
      await page.keyboard.press("Control+a");
      await says(page, "richHeading1", "mixed");
      await says(page, "richNumbers", "true");
      await says(page, "richAlignCenter", "true");

      // Pressed again, a list goes. Undo brings it back.
      await page.locator("#richNumbers").click();
      await revIs(page, 6);
      await says(page, "richNumbers", "false");
      await ready(page);
      await listed(page, 2, lines[2], false);
      await page.keyboard.press("Control+z");
      await revIs(page, 7);
      await says(page, "richNumbers", "true");
      await ready(page);

      // The caret and what is composed run the way the paragraph is told to.
      await page.keyboard.press("Control+End");
      await page.locator('#caretOverlay[data-block="2"][aria-busy="false"]').waitFor();
      assert.equal(await overlay(page).getAttribute("dir"), rtl ? "rtl" : "ltr");
      await page.locator(rtl ? "#richLtr" : "#richRtl").click();
      await revIs(page, 8);
      await page.locator(`#caretOverlay[data-block="2"][dir="${rtl ? "ltr" : "rtl"}"][aria-busy="false"]`).waitFor();
      await says(page, own, "false");

      const saved = await save(page);
      const xml = documentXml(saved.bytes);
      assert.equal(count(xml, /<w:jc w:val="center"\/>/g), 3, xml);
      assert.equal(count(xml, /<w:pStyle w:val="Heading1"\/>/g), 1, xml);
      assert.equal(count(xml, /<w:numPr>/g), 3, xml);
      await closeDocument(page);
      await openFile(page, "again.docx", saved.bytes);
      await rich(page, { rev: "0" });
      await overlay(page).focus();
      await page.locator('#caretOverlay[data-block="0"][aria-busy="false"]').waitFor();
      for (const id of ["richHeading1", "richAlignCenter", "richNumbers", own]) await says(page, id, "true");
      await page.keyboard.press("Control+a");
      await says(page, "richHeading1", "mixed");
      await says(page, own, "mixed");
      for (const id of ["richAlignCenter", "richNumbers"]) await says(page, id, "true");
      assert.ok(!log.join("\n").includes(word), "the log has no text of the document");
    });

    test(`${name} ${lang} a whole table is not set, which is said, and the text of a cell is`, async t => {
      const { origin } = await serve(t);
      const browser = await engine.launch();
      t.after(() => browser.close());
      const { page } = await open(browser, origin);
      await setLang(page, lang);
      await openFile(page, "table.docx", docx(
        paragraph(word, rtl) + table([[["A1", false], ["B1", false]]]) + paragraph(word, rtl)));
      await rich(page, { rev: "0" });
      await overlay(page).focus();
      await at(page, 0, word);
      await page.keyboard.press("Control+a");
      await page.locator('#caretOverlay[data-block="2"][aria-busy="false"]').waitFor();
      await page.locator("#richHeading2").click();
      await page.waitForFunction(
        wanted => (document.querySelector("#statusFile") as HTMLElement).innerText.trim() === wanted, strings.richUnset);
      await ready(page);
      assert.equal(await rev(page), 0);

      await page.keyboard.press("Control+Home");
      await at(page, 0, word);
      await says(page, "richHeading2", "false");
      await page.keyboard.press("ArrowDown");
      await page.locator('#caretOverlay[data-cell][aria-busy="false"]').waitFor();
      await page.locator("#richAlignEnd").click();
      await revIs(page, 1);
      await says(page, "richAlignEnd", "true");
      await ready(page);
      assert.notEqual(await overlay(page).getAttribute("data-cell"), null, "the caret is in the cell still");
      const xml = documentXml((await save(page)).bytes);
      assert.match(xml, /<w:tc>(?:(?!<\/w:tc>).)*<w:jc w:val="right"\/>(?:(?!<\/w:tc>).)*<\/w:tc>/s);
      assert.equal(count(xml, /<w:jc /g), 1, xml);
    });
  }

  test(`${name} an OpenDocument text keeps headings, alignment and lists`, async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page } = await open(browser, origin);
    const lines = ["Title", "Side", "Item"];
    const set = ["richHeading2", "richAlignEnd", "richBullets"];
    await openFile(page, "text.odt", odt(lines));
    await rich(page, { rev: "0", use: "editing" });
    await overlay(page).focus();
    await at(page, 0, lines[0]);
    for (const [block, id] of set.entries()) {
      if (block > 0) await page.keyboard.press("ArrowDown");
      await at(page, block, lines[block]);
      await says(page, id, "false");
      await page.locator("#" + id).click();
      await revIs(page, block + 1);
      await says(page, id, "true");
      await ready(page);
    }
    const saved = await save(page);
    assert.match(saved.name, /\.odt$/);
    const xml = unzip(saved.bytes).get("content.xml")!.toString("utf8");
    assert.match(xml, /<text:h [^>]*text:outline-level="2"/);
    assert.match(xml, /fo:text-align="end"/);
    assert.match(xml, /<text:list[ >]/);
    await closeDocument(page);
    await openFile(page, "again.odt", saved.bytes);
    await rich(page, { rev: "0", use: "editing" });
    await overlay(page).focus();
    for (const [block, id] of set.entries()) {
      if (block > 0) await page.keyboard.press("ArrowDown");
      await page.locator(`#caretOverlay[data-block="${block}"][aria-busy="false"]`).waitFor();
      await says(page, id, "true");
    }
  });
}
