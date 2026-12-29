/**
 * S01-03 part 2 browser contract: a DOCX is edited in place through the caret
 * overlay, saved by the engine and reopened, in all three engines.
 *
 * Runs against the staged release through the real edge gateway handler. Documents
 * are built here from synthetic text. A real input method and a screen reader cannot
 * run in CI, so composition is driven as the DOM event sequences input methods are
 * known to produce, and assistive technology is checked through the accessibility
 * tree the browser exposes.
 */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { chromium, firefox, webkit } from "playwright";
import {
  at, closeDocument, documentXml, docx, drive, fixture, locales, nodeIs, odtFilename, open, openDocument, openFile,
  overlay, paragraph,
  presented, rev, revIs, rich, save, select, selectEnd, selection, serve, setLang, setValue, slowWorker, table, trackedChanges, trap,
  twoPages, unzip, zip, still,
  fingers,
} from "./nosos-kit.ts";
import { holdWorker } from "./scene-kit.ts";

const secrets = /TOP_SECRET_DOCUMENT_BODY|VAULT_KEY_XYZ|مُحَمَّدٌ|Second paragraph|Edited|ابت/;

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  test(name + " shortening a paragraph inserts it in document order in the outline", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page } = await open(browser, origin);
    const body = "Long body paragraph ".repeat(4);
    await openFile(page, "outline.docx", docx(paragraph("First") + paragraph(body) + paragraph("Last")));
    await rich(page);
    await overlay(page).focus();
    // The engine looks the first paragraph up. Until it is here there is no end to go to.
    await at(page, 0, "First");
    await selectEnd(page);
    await page.keyboard.press("ArrowDown");
    await at(page, 1);
    await select(page, 0, body.length);
    await page.keyboard.insertText("Middle");
    await page.locator("#outline-1").waitFor({ state: "attached" });
    assert.deepEqual(await page.locator("#documentOutline p").allTextContents(), ["First", "Middle", "Last"]);
  });

  test(name + " text typed before the first caret is there goes into the document", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const opened = async (first: string) => {
      const shell = await open(browser, origin);
      // As on a phone the document waits for a tap. Elsewhere it has its caret by itself.
      await fingers(shell.page);
      await openFile(shell.page, "early.docx", docx(paragraph(first) + paragraph("Last")));
      await rich(shell.page, { rev: "0" });
      return shell;
    };

    // By keyboard, with the engine slow to say where the caret is.
    let { page, log } = await opened("First");
    let release = await holdWorker(page);
    await overlay(page).focus();
    await page.keyboard.type("Edited ");
    assert.equal(await overlay(page).getAttribute("data-block"), null, "no caret yet");
    // Closing now would lose it, so it is asked about.
    const asks = '.confirm-dialog[aria-labelledby="dirtyTitle"]';
    await page.locator("#btnCloseDoc").click();
    await page.locator(asks).waitFor();
    await page.locator("#btnStay").click();
    await page.locator(asks).waitFor({ state: "hidden" });
    assert.ok((await release()) > 0, "the caret was asked for");
    await at(page, 0, "Edited First");
    await nodeIs(page, 0, "Edited First");
    await page.locator("#modeChip.dirty").waitFor();
    assert.deepEqual(await selection(page), [7, 7]);
    assert.match(documentXml((await save(page)).bytes), /Edited/);
    assert.doesNotMatch(log.join("\n"), secrets);

    // By pointer: a press on the page, and typing at once.
    ({ page, log } = await opened("Start"));
    release = await holdWorker(page);
    const canvas = (await page.locator("#engineCanvas").boundingBox())!;
    await page.mouse.click(canvas.x + canvas.width / 2, canvas.y + 105);
    await page.locator("#caretOverlay:focus").waitFor();
    await page.keyboard.type("Edited");
    assert.ok((await release()) > 0, "the press was held back");
    await page.locator("#modeChip.dirty").waitFor();
    await page.locator('#caretOverlay[data-block][aria-busy="false"]').waitFor();
    assert.match(await overlay(page).inputValue(), /Edited/);
    assert.doesNotMatch(log.join("\n"), secrets);

    // The worker stops before it says what is under the press, and a save waits for the text.
    // The press is done again, and the text is in the one file.
    ({ page, log } = await opened("Start"));
    let downloads = 0;
    page.on("download", () => downloads++);
    await holdWorker(page);
    await page.mouse.click(canvas.x + canvas.width / 2, canvas.y + 105);
    await page.locator("#caretOverlay:focus").waitFor();
    await page.keyboard.type("Edited");
    await page.keyboard.press("Control+s");
    const [file] = await Promise.all([page.waitForEvent("download"),
      page.evaluate(() => (window as unknown as { __break: () => number }).__break())]);
    assert.match(documentXml(readFileSync(await file.path())), /Edited/);
    await page.waitForTimeout(300);
    assert.equal(downloads, 1, "one save, one file");
    assert.equal(await page.locator("#draftReview").isVisible(), false);
    assert.doesNotMatch(log.join("\n"), secrets);
  });

  test(name + " a save while the engine restarts has the last letters or says that it failed", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    for (const sent of [false, true]) {
      const { page } = await open(browser, origin);
      await openFile(page, "restart.docx", docx(paragraph("Start")));
      await rich(page);
      await overlay(page).focus();
      await at(page, 0, "Start");
      await selectEnd(page);
      await page.keyboard.type("1");
      // The file that is kept has the text up to here.
      assert.match(documentXml((await save(page)).bytes), /Start1/);
      await at(page, 0, "Start1");
      let downloads = 0;
      page.on("download", () => downloads++);
      await page.evaluate(() => {
        const said: string[] = [];
        (window as unknown as { said: string[] }).said = said;
        new MutationObserver(() => said.push(document.querySelector("#toast")?.textContent ?? ""))
          .observe(document.querySelector("#toast")!, { childList: true, characterData: true, subtree: true });
      });
      await holdWorker(page);
      // On its way when the worker stops: a letter, or only a key that moves.
      await page.keyboard.press(sent ? "2" : "Home");
      if (!sent) await page.keyboard.type("2");
      const stop = () => page.evaluate(() => (window as unknown as { __break: () => number }).__break());
      if (sent) {
        await stop();
        await page.keyboard.press("Control+s");
        await page.waitForFunction(wanted =>
          (window as unknown as { said: string[] }).said.some(text => text.includes(wanted)),
          locales.en.sceneEditsHeld as string);
        await page.waitForTimeout(300);
        assert.equal(downloads, 0, "no file without the letter");
      } else {
        const saved = page.waitForEvent("download");
        await stop();
        await page.keyboard.press("Control+s");
        assert.match(documentXml(readFileSync(await (await saved).path())), /2Start1/);
        await page.waitForTimeout(300);
        assert.equal(downloads, 1, "one save, one file");
      }
    }
  });

  test(name + " a document that opens is ready to type in", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const ready = '#caretOverlay:focus[data-block="0"]';
    for (const lang of ["en", "ar"]) {
      // A new document, from its card on the start page.
      const { page } = await open(browser, origin);
      await setLang(page, lang);
      await page.locator('.app-card[data-app="nosos"]').click();
      await rich(page);
      await page.locator(ready).waitFor();
      await page.keyboard.type("Ready");
      await nodeIs(page, 0, "Ready");
      // And one that is opened.
      const other = await open(browser, origin);
      await setLang(other.page, lang);
      await openFile(other.page, "ready.docx", docx(paragraph("First")));
      await rich(other.page);
      await other.page.locator(ready).waitFor();
      await other.page.keyboard.type("At ");
      await nodeIs(other.page, 0, "At First");
    }
    // Typing starts after the page has the keyboard and before the engine says where the caret is.
    const early = await open(browser, origin);
    await slowWorker(early.page, 250);
    await openFile(early.page, "early.docx", docx(paragraph("First")));
    await early.page.locator("#caretOverlay:focus:not([data-block])").waitFor();
    await early.page.keyboard.type("At ");
    await nodeIs(early.page, 0, "At First");
    // On a phone the keys would cover the page: it waits for a tap.
    const { page } = await open(browser, origin);
    await fingers(page);
    await openFile(page, "phone.docx", docx(paragraph("First")));
    await rich(page);
    await page.waitForTimeout(300);
    assert.equal(await page.locator("#caretOverlay:focus").count(), 0);
  });

  test(name + " a save that waits makes no file without text that found no place", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    for (const lang of ["en", "ar"] as const) {
      const { page } = await open(browser, origin);
      await setLang(page, lang);
      await fingers(page);
      // Only a table: there is no paragraph the caret goes to by itself.
      await openFile(page, "table.docx", docx(table([[["Cell", false], ["Next", false]]])));
      await rich(page);
      let downloads = 0;
      page.on("download", () => downloads++);
      const release = await holdWorker(page);
      await overlay(page).focus();
      await page.keyboard.type("Edited");
      await page.keyboard.press("Control+s");
      await release();
      await page.waitForFunction(
        wanted => document.querySelector("#toast.show")?.textContent?.trim() === wanted,
        locales[lang].richUntaken + " " + locales[lang].saveFailed);
      await page.locator("#draftReview:not([hidden])").waitFor();
      assert.equal(await page.locator("#draftText").textContent(), "Edited");
      await page.waitForTimeout(300);
      assert.equal(downloads, 0, "no file without it");
      // A new save has a file, and says what is not in it.
      await Promise.all([page.waitForEvent("download"), page.keyboard.press("Control+s")]);
      await page.waitForFunction(
        wanted => document.querySelector("#toast.show")?.textContent?.trim() === wanted,
        locales[lang].toastDownloadOffered + ". " + locales[lang].saveWithoutDraft);
      // It is in no document yet, so closing asks about it.
      const asks = '.confirm-dialog[aria-labelledby="dirtyTitle"]';
      await page.locator("#btnCloseDoc").click();
      await page.locator(asks).waitFor();
      await page.locator("#btnStay").click();
      await page.locator(asks).waitFor({ state: "hidden" });
      // A press finds a place, in a cell here, and the text goes in there.
      const canvas = (await page.locator("#engineCanvas").boundingBox())!;
      await page.mouse.click(canvas.x + 120, canvas.y + 85);
      const placed = page.locator('#caretOverlay[data-block][aria-busy="false"]');
      await placed.waitFor();
      await page.locator("#draftApply:not([disabled])").click();
      await page.locator("#modeChip.dirty").waitFor();
      await placed.waitFor();
      assert.match(await overlay(page).inputValue(), /Edited/);
    }
  });

  test(name + " edits a DOCX in place, saves what the engine writes and reopens it", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log } = await open(browser, origin);
    const original = twoPages();
    const latin = fixture.latinLine;

    await openFile(page, fixture.docxFilename, original);
    await rich(page, { generation: "1", rev: "0" });
    // One textbox: the overlay. The plain surface is gone from the tree.
    assert.equal(await page.getByRole("textbox").count(), 1);
    assert.equal(await page.getByRole("textbox").getAttribute("id"), "caretOverlay");
    assert.equal(await page.locator("#editorSurface").isVisible(), false);
    assert.equal((await page.locator("#engineMode").innerText()).trim(), locales.en.richModeEditing);
    // Untouched, the file is saved byte for byte.
    assert.deepEqual((await save(page)).bytes, original);

    // By keyboard: focus lands in the first paragraph, with its direction and language.
    await overlay(page).focus();
    await at(page, 0, fixture.mixedLine);
    assert.equal(await overlay(page).getAttribute("dir"), "rtl");
    assert.equal(await overlay(page).getAttribute("lang"), "ar");
    const canvas = (await page.locator("#engineCanvas").boundingBox())!;
    const first = (await overlay(page).boundingBox())!;
    assert.ok(first.x >= canvas.x && first.y >= canvas.y, "the overlay sits on the page");
    assert.ok(first.x + first.width <= canvas.x + canvas.width + 1);
    assert.ok(first.y + first.height <= canvas.y + canvas.height + 1);

    // Down from the end of a paragraph goes to the next one.
    await selectEnd(page);
    await page.keyboard.press("ArrowDown");
    await at(page, 1, latin);
    assert.equal(await overlay(page).getAttribute("dir"), "ltr");
    assert.equal(await overlay(page).getAttribute("lang"), null);
    const second = (await overlay(page).boundingBox())!;
    assert.ok(second.y > first.y, "the second paragraph is below the first: " + JSON.stringify({
      first, second, canvas, scroll: await page.locator("#enginePanel").getAttribute("data-engine-scroll"),
    }));
    // Up from its start goes back, to the end of the one above.
    await select(page, 0);
    await page.keyboard.press("ArrowUp");
    await at(page, 0, fixture.mixedLine);
    assert.deepEqual(await selection(page), [fixture.mixedLine.length, fixture.mixedLine.length]);

    // By pointer: a press on the page puts the caret in the paragraph under it.
    await page.mouse.click(second.x + 40, second.y + second.height / 2);
    await at(page, 1, latin);
    await page.locator("#caretOverlay:focus").waitFor();
    await page.mouse.click(first.x + first.width - 40, first.y + first.height / 2);
    await at(page, 0, fixture.mixedLine);
    await page.mouse.click(second.x + 40, second.y + second.height / 2);
    await at(page, 1, latin);

    // Typing: each key is one edit, and the document is dirty at once.
    await select(page, 0);
    await page.keyboard.type("Edited ");
    let text = "Edited " + latin;
    await nodeIs(page, 1, text);
    await revIs(page, 7);
    await at(page, 1, text);
    assert.deepEqual(await selection(page), [7, 7]);

    // Enter splits the paragraph at the caret, and Backspace at its start joins it.
    await select(page, 6);
    await page.keyboard.press("Enter");
    await at(page, 2, " " + latin);
    await nodeIs(page, 1, "Edited");
    await nodeIs(page, 2, " " + latin);
    await nodeIs(page, 3, "Line " + "TOP_SECRET_DOCUMENT_BODY_VAULT_KEY_XYZ" + " 0");
    assert.deepEqual(await selection(page), [0, 0]);
    await page.keyboard.press("Backspace");
    await at(page, 1, text);
    await nodeIs(page, 1, text);
    await nodeIs(page, 2, "Line " + "TOP_SECRET_DOCUMENT_BODY_VAULT_KEY_XYZ" + " 0");
    assert.deepEqual(await selection(page), [6, 6]);

    // Formatting, by shortcut, by pointer and by keyboard in the toolbar.
    let count = await rev(page);
    await select(page, 0, 6);
    await page.keyboard.press("Control+b");
    await revIs(page, ++count);
    await at(page, 1, text);
    await select(page, 7, 13);
    await page.locator("#richItalic").click();
    await revIs(page, ++count);
    await page.locator("#caretOverlay:focus").waitFor();
    assert.deepEqual(await selection(page), [7, 13], "the toolbar keeps the selection");
    await at(page, 1, text);
    await select(page, 14, 23);
    await page.locator("#richBold").focus();
    const mirrored = await page.evaluate(() => document.documentElement.dir === "rtl");
    assert.equal(mirrored, false);
    await page.keyboard.press("ArrowRight");
    await page.locator("#richItalic:focus").waitFor();
    await page.keyboard.press("ArrowRight");
    await page.locator("#richUnderline:focus").waitFor();
    await page.keyboard.press("ArrowLeft");
    await page.locator("#richItalic:focus").waitFor();
    await page.keyboard.press("ArrowRight");
    await page.keyboard.press("Enter");
    await revIs(page, ++count);
    await page.locator("#caretOverlay:focus").waitFor();
    await at(page, 1, text);
    let xml = documentXml((await save(page)).bytes);
    assert.match(xml, /<w:b\b/);
    assert.match(xml, /<w:i\b/);
    assert.match(xml, /<w:u\b/);
    assert.ok(xml.includes("Edited"));

    // Undo and redo are single steps, by shortcut and from the toolbar.
    await page.keyboard.press("Control+z");
    await revIs(page, ++count);
    await at(page, 1, text);
    assert.doesNotMatch(documentXml((await save(page)).bytes), /<w:u\b/);
    await page.keyboard.press("Control+y");
    await revIs(page, ++count);
    await at(page, 1, text);
    assert.match(documentXml((await save(page)).bytes), /<w:u\b/);
    await page.locator("#richUndo").click();
    await revIs(page, ++count);
    await at(page, 1, text);
    await page.locator("#richRedo").click();
    await revIs(page, ++count);
    await at(page, 1, text);
    // Two words are bold. Only the first one is cleared.
    await select(page, 27, 34);
    await page.keyboard.press("Control+b");
    await revIs(page, ++count);
    await at(page, 1, text);
    await select(page, 0, 6);
    await page.locator("#richClear").click();
    await revIs(page, ++count);
    await at(page, 1, text);

    // Plain text in, plain text out: pasted markup is literal.
    await selectEnd(page);
    await page.keyboard.insertText(fixture.pastedMarkup);
    text += fixture.pastedMarkup;
    await nodeIs(page, 1, text);
    await at(page, 1, text);
    assert.equal(await page.locator("#engineSemantics b").count(), 0);

    // Saved by the engine, and reopened as the same document, still editable.
    const saved = await save(page);
    assert.equal(saved.name, fixture.docxFilename);
    assert.equal(saved.bytes.subarray(0, 2).toString("latin1"), "PK");
    const again = await open(browser, origin);
    await openFile(again.page, fixture.docxFilename, saved.bytes);
    await rich(again.page, { rev: "0" });
    await nodeIs(again.page, 0, fixture.mixedLine);
    await nodeIs(again.page, 1, text);
    await nodeIs(again.page, 2, "Line " + "TOP_SECRET_DOCUMENT_BODY_VAULT_KEY_XYZ" + " 0");
    assert.equal(await again.page.locator("#engineSemantics > p").count(), 72);
    // Clearing took bold from the first word. The bold, italic and underlined words it was
    // not asked about are so in the file, and bold is shown again when it is opened.
    xml = documentXml(saved.bytes);
    const looks = (tag: string) => [...xml.matchAll(/<w:r>[^]*?<\/w:r>/g)].map(run => run[0])
      .filter(run => run.includes(tag)).map(run => />([^<>]*)<\/w:t>/.exec(run)?.[1]);
    assert.deepEqual(looks("<w:b/>"), ["English"]);
    assert.deepEqual(looks("<w:i/>"), ["Second"]);
    assert.deepEqual(looks('<w:u w:val="single"/>'), ["paragraph"]);
    await overlay(again.page).focus();
    await at(again.page, 0, fixture.mixedLine);
    await selectEnd(again.page);
    await again.page.keyboard.press("ArrowDown");
    await at(again.page, 1, text);
    await select(again.page, 29);
    await again.page.keyboard.press("ArrowRight");
    await again.page.locator('#richBold[aria-pressed="true"]').waitFor();
    await select(again.page, 2);
    await again.page.keyboard.press("ArrowRight");
    await again.page.locator('#richBold[aria-pressed="false"]').waitFor();

    // Nothing from the document reaches the console.
    assert.doesNotMatch(log.concat(again.log).join("\n"), secrets);
  });

  test(name + " starts a new document as a DOCX and keeps a quick note as text", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log } = await open(browser, origin);

    await page.locator('.app-card[data-app="nosos"]').click();
    await page.locator("#editorView.active").waitFor();
    await rich(page, { rev: "0" });
    assert.equal(await page.getByRole("textbox").count(), 1);
    // The empty document is already a file.
    const empty = await save(page);
    assert.equal(empty.name, "Untitled.docx");
    assert.equal(empty.bytes.subarray(0, 2).toString("latin1"), "PK");

    await overlay(page).focus();
    await at(page, 0, "");
    await page.keyboard.insertText(fixture.mixedLine);
    await nodeIs(page, 0, fixture.mixedLine);
    await revIs(page, 1);
    await at(page, 0, fixture.mixedLine);
    await page.keyboard.press("Enter");
    await at(page, 1, "");
    await page.keyboard.type("Two");
    await nodeIs(page, 1, "Two");
    await at(page, 1, "Two");

    const saved = await save(page);
    assert.ok(documentXml(saved.bytes).includes("Two"));
    const again = await open(browser, origin);
    await openFile(again.page, "Untitled.docx", saved.bytes);
    await rich(again.page, { rev: "0" });
    await nodeIs(again.page, 0, fixture.mixedLine);
    await nodeIs(again.page, 1, "Two");
    assert.equal(await again.page.locator("#engineSemantics > p").count(), 2);

    // A quick note is still plain text in the shell's own surface.
    const note = await open(browser, origin);
    await note.page.locator("#btnKeepTop").click();
    await note.page.locator("#editorSurface:focus").waitFor();
    await presented(note.page, { rich: "false" });
    assert.equal(await note.page.getByRole("textbox").count(), 1);
    assert.equal(await note.page.getByRole("textbox").getAttribute("id"), "editorSurface");
    assert.equal(await note.page.locator("#editorSurface").evaluate((el: HTMLTextAreaElement) => el.readOnly), false);
    assert.equal(await note.page.locator("#caretOverlay").isVisible(), false);
    // Saving by pointer leaves the keyboard in the text: undo still reaches it.
    await note.page.keyboard.type("Note");
    await note.page.waitForFunction(
      () => (document.querySelector("#editorSurface") as HTMLTextAreaElement).value === "Note");
    await note.page.locator("#btnSaveTop:not([disabled])").waitFor();
    const [download] = await Promise.all([
      note.page.waitForEvent("download"), note.page.locator("#btnSaveTop").click(),
    ]);
    assert.equal(await download.failure(), null);
    await note.page.locator("#editorSurface:focus").waitFor();
    await note.page.keyboard.press("Control+z");
    await note.page.waitForFunction(() => {
      const value = (document.querySelector("#editorSurface") as HTMLTextAreaElement).value;
      return value !== "Note" && "Note".startsWith(value);
    });
    // The shell never writes over what was typed, so the browser's history is whole:
    // redo brings the text back.
    await note.page.keyboard.press("Control+Shift+z");
    await note.page.waitForFunction(
      () => (document.querySelector("#editorSurface") as HTMLTextAreaElement).value === "Note");

    assert.doesNotMatch(log.concat(again.log, note.log).join("\n"), secrets);
  });

  test(name + " Ctrl+S right after typing waits for the engine and has every letter", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log } = await open(browser, origin);
    await openFile(page, "note.docx", docx(paragraph("Start")));
    await rich(page, { generation: "1", rev: "0" });
    await overlay(page).focus();
    await at(page, 0, "Start");
    await selectEnd(page);
    let downloads = 0;
    page.on("download", () => downloads++);
    const release = await holdWorker(page);
    await page.keyboard.type(" and end");
    await page.keyboard.press("Control+s");
    await page.waitForTimeout(300);
    assert.equal(downloads, 0, "the engine has not written it yet");
    const [file] = await Promise.all([page.waitForEvent("download"), release()]);
    const words = documentXml(readFileSync(await file.path())).matchAll(/<w:t(?: [^>]*)?>([^<]*)/g);
    assert.match([...words].map(word => word[1]).join(""), /Start and end/);
    await page.waitForTimeout(300);
    assert.equal(downloads, 1, "one save, one file");
    assert.doesNotMatch(log.join("\n"), secrets);
  });

  test(name + " Ctrl+S with an edit the engine refuses gives no file and says why", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log } = await open(browser, origin);
    await openFile(page, "note.docx", docx(paragraph("Start")));
    await rich(page, { generation: "1", rev: "0" });
    await overlay(page).focus();
    await at(page, 0, "Start");
    let downloads = 0;
    page.on("download", () => downloads++);
    const release = await holdWorker(page);
    // A control character, as some programs put on the clipboard: a paragraph cannot hold it.
    await drive(page, [{ kind: "input", value: "Start and end\u0001", inputType: "insertFromPaste" }]);
    await page.keyboard.press("Control+s");
    await page.waitForTimeout(300);
    assert.equal(downloads, 0, "the edit is on its way");
    assert.ok((await release()) > 0, "the edit was held back");
    await page.waitForFunction(
      wanted => document.querySelector("#toast.show")?.textContent?.trim() === wanted,
      locales.en.richRejected + " " + locales.en.saveFailed);
    await at(page, 0, "Start");
    await page.waitForTimeout(300);
    assert.equal(downloads, 0, "no file without the text");
    assert.equal(await rev(page), 0);
    // The next save is a new one, and there is nothing to wait for.
    await Promise.all([page.waitForEvent("download"), page.keyboard.press("Control+s")]);
    assert.doesNotMatch(log.join("\n"), secrets);
  });

  test(name + " commits a composition on the overlay once, whatever order its events arrive in", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log } = await open(browser, origin);
    const settled = async (wanted: number, text: string) => {
      await revIs(page, wanted);
      await nodeIs(page, 0, text);
      await at(page, 0, text);
    };
    /** Give a wrong commit time to show up before asserting that nothing changed. */
    const unchanged = async (wanted: number, text: string) => {
      await page.waitForTimeout(300);
      assert.equal(await rev(page), wanted);
      assert.equal(await page.locator("#engine-node-0").textContent(), text);
    };

    await openFile(page, fixture.docxFilename, docx(paragraph(fixture.base, true) + paragraph(fixture.latinLine)));
    await rich(page, { generation: "1", rev: "0" });
    await overlay(page).focus();
    await at(page, 0, fixture.base);

    // Text still being composed never reaches the engine, and shortcuts wait.
    await drive(page, [{ kind: "start" }, { kind: "input", value: fixture.preedit, composing: true }]);
    await page.locator("#caretOverlay.composing").waitFor();
    await select(page, 0, 2);
    await page.keyboard.press("Control+b");
    await unchanged(0, fixture.base);
    assert.equal(await page.locator("#btnSaveTop").isDisabled(), true, "saving waits for the composition");

    // `compositionend` before the final `input`: one commit, and the repeat is ignored.
    await setValue(page, fixture.composed);
    await drive(page, [{ kind: "end" }, { kind: "input", value: fixture.composed }]);
    await settled(1, fixture.composed);
    await unchanged(1, fixture.composed);
    assert.equal(await page.locator("#caretOverlay.composing").count(), 0);

    // A combining mark joins the letter before it, in one commit.
    await drive(page, [
      { kind: "start" },
      { kind: "input", value: fixture.withKasra, composing: true },
      { kind: "end" },
    ]);
    await settled(2, fixture.withKasra);

    // A cancelled composition leaves the text as it was.
    await drive(page, [{ kind: "start" }, { kind: "input", value: fixture.withKasra + "x", composing: true }]);
    await setValue(page, fixture.withKasra);
    await drive(page, [{ kind: "end" }]);
    await unchanged(2, fixture.withKasra);

    // The final `input` before `compositionend`, not flagged as composing.
    let text = fixture.withKasra + " A";
    await drive(page, [{ kind: "start" }, { kind: "input", value: text }, { kind: "end" }]);
    await settled(3, text);

    // Focus leaving the surface ends the composition, and a late end adds nothing.
    text += "B";
    await drive(page, [{ kind: "start" }, { kind: "input", value: text, composing: true }, { kind: "blur" }]);
    await settled(4, text);
    await drive(page, [{ kind: "end" }, { kind: "input", value: text }]);
    await unchanged(4, text);

    // Pasted markup stays literal text.
    text += fixture.pastedMarkup;
    await drive(page, [{ kind: "input", value: text, inputType: "insertFromPaste" }]);
    await settled(5, text);
    assert.equal(await page.locator("#engineSemantics b").count(), 0);

    // The count is exact: one more edit is one more revision, and one undo takes
    // exactly the last composition back.
    text += "!";
    await drive(page, [{ kind: "input", value: text }]);
    await settled(6, text);
    await page.keyboard.press("Control+z");
    await settled(7, text.slice(0, -1));
    // The other paragraph was never touched.
    await nodeIs(page, 1, fixture.latinLine);

    assert.doesNotMatch(log.join("\n"), /ابت|onclick|تَقْرِير/);
  });

  test(name + " keeps the caret and an open composition through a worker crash", async t => {
    const { origin, state } = await serve(t);
    state.traps = ["maktab-trap-1", "maktab-trap-2"];
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log } = await open(browser, origin);
    const generation = (wanted: number) =>
      page.locator(`#enginePanel[data-engine-generation="${wanted}"][data-engine-status="ready"]`).waitFor();

    await openFile(page, fixture.docxFilename, docx(paragraph(fixture.base, true) + paragraph(fixture.latinLine)));
    await rich(page, { generation: "1", rev: "0" });
    await overlay(page).focus();
    await at(page, 0, fixture.base);
    await selectEnd(page);
    await page.keyboard.insertText("x");
    let text = fixture.base + "x";
    await nodeIs(page, 0, text);
    await at(page, 0, text);

    // A trap after an acknowledged edit: the worker restarts, the edit is replayed
    // and the caret returns to its logical place.
    await trap(page, "maktab-trap-1");
    await generation(2);
    await nodeIs(page, 0, text);
    await at(page, 0, text);
    assert.deepEqual(await selection(page), [text.length, text.length]);
    assert.equal(await overlay(page).evaluate((el: HTMLTextAreaElement) => el.readOnly), false);
    assert.equal(await page.getByRole("textbox").count(), 1);
    // Typing goes on in the restarted worker.
    await page.keyboard.insertText("y");
    text += "y";
    await nodeIs(page, 0, text);
    await at(page, 0, text);
    const before = await rev(page);

    // A trap during pre-edit: the composition stays in the surface, outside the worker.
    const preedit = text + "t";
    await drive(page, [{ kind: "start" }, { kind: "input", value: preedit, composing: true }]);
    await trap(page, "maktab-trap-2");
    await generation(3);
    assert.equal(await overlay(page).inputValue(), preedit, "the composing surface is never replaced");
    assert.equal(await overlay(page).evaluate((el: HTMLTextAreaElement) => el.readOnly), false);
    await nodeIs(page, 0, text);

    // It ends on a restarted worker, so it is kept for review and not applied.
    await setValue(page, text + "ت");
    await drive(page, [{ kind: "end" }]);
    await page.locator("#draftReview").waitFor({ state: "visible" });
    assert.equal(await page.locator("#draftText").textContent(), "ت");
    assert.equal(await page.getByRole("group", { name: locales.en.draftReviewTitle }).count(), 1);
    await page.waitForFunction(
      wanted => (document.querySelector("#statusFile") as HTMLElement).innerText.trim() === wanted,
      locales.en.imeConflict);
    await at(page, 0, text);
    assert.equal(await rev(page), before);
    await page.waitForTimeout(300);
    assert.equal(await rev(page), before, "nothing is applied without confirmation");
    assert.equal(await page.locator("#engine-node-0").textContent(), text);
    // The edited document can be saved meanwhile. The draft is not in the file.
    await save(page);
    await page.waitForFunction(
      wanted => (document.querySelector("#statusFile") as HTMLElement).innerText.trim() === wanted,
      locales.en.toastDownloadOffered + ". " + locales.en.saveWithoutDraft);

    // Confirmed: applied as one edit, which one undo takes back whole.
    await page.locator("#draftApply:not([disabled])").click();
    await nodeIs(page, 0, text + "ت");
    await revIs(page, before + 1);
    await at(page, 0, text + "ت");
    await page.locator("#draftReview").waitFor({ state: "hidden" });
    await page.locator("#caretOverlay:focus").waitFor();
    await page.keyboard.press("Control+z");
    await nodeIs(page, 0, text);
    await revIs(page, before + 2);
    await at(page, 0, text);

    assert.match(log.join("\n"), /worker\.trap/);
    assert.doesNotMatch(log.join("\n"), secrets);
  });

  test(name + " writing to a chosen file says when text in the box is not in it", async t => {
    const { origin, state } = await serve(t);
    state.traps = ["maktab-trap-1"];
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log } = await open(browser, origin);
    // The browser's own file windows: one gives the document, the other a new file.
    await page.evaluate(bytes => {
      const handle = (content: Uint8Array) => {
        const self = {
          content,
          getFile: async () => new File([self.content], "note.docx", { lastModified: 1 }),
          isSameEntry: async (other: unknown) => other === self,
          queryPermission: async () => "granted",
          createWritable: async () => ({
            write: async (written: Uint8Array) => { self.content = new Uint8Array(written); },
            close: async () => {},
            abort: async () => {},
          }),
        };
        return self;
      };
      const target = handle(new Uint8Array());
      Object.assign(window, {
        target,
        showOpenFilePicker: async () => [handle(new Uint8Array(bytes))],
        showSaveFilePicker: async () => target,
      });
    }, [...docx(paragraph("Start"))]);
    await page.locator("#btnOpenTop").click();
    await rich(page, { generation: "1", rev: "0" });
    await overlay(page).focus();
    await at(page, 0, "Start");
    await selectEnd(page);
    await page.keyboard.insertText("ed");
    await at(page, 0, "Started");
    // The worker stops while a word is composed, so the word waits in the box.
    await drive(page, [{ kind: "start" }, { kind: "input", value: "Started word", composing: true }]);
    await trap(page, "maktab-trap-1");
    await rich(page, { generation: "2" });
    await setValue(page, "Started word");
    await drive(page, [{ kind: "end" }]);
    await page.locator("#draftReview").waitFor({ state: "visible" });
    await at(page, 0, "Started");

    let downloads = 0;
    page.on("download", () => downloads++);
    await page.locator('#enginePanel[data-engine-saved="true"]').waitFor();
    await page.locator("#btnSaveTop:not([disabled])").click();
    await page.waitForFunction(
      wanted => (document.querySelector("#statusFile") as HTMLElement).innerText.trim() === wanted,
      locales.en.toastSaved + ". " + locales.en.saveWithoutDraft);
    const written = await page.evaluate(
      () => [...(window as unknown as { target: { content: Uint8Array } }).target.content]);
    const words = [...documentXml(Buffer.from(written)).matchAll(/<w:t(?: [^>]*)?>([^<]*)/g)];
    assert.equal(words.map(word => word[1]).join(""), "Started");
    assert.equal(downloads, 0, "written to the chosen file, not downloaded");
    assert.doesNotMatch(log.join("\n"), /Started word/);
  });

  test(name + " toggles formats under any layout, undoes typing a word at a time and edits lists as Word does", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log } = await open(browser, origin);
    const numbered = '<w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>';
    const body = paragraph("Alpha beta")
      + "<w:p>" + numbered + '<w:r><w:t xml:space="preserve">Item</w:t></w:r></w:p>'
      + "<w:p>" + numbered + "</w:p>"
      + paragraph("After");
    await openFile(page, "lists.docx", docx(body));
    await rich(page, { rev: "0" });
    await overlay(page).focus();
    await at(page, 0, "Alpha beta");
    const bold = page.locator("#richBold");
    const said = () => page.locator("#richAnnounce").innerText().then(text => text.replace(/​/g, "").trim());
    assert.equal(await page.locator("#richAnnounce").getAttribute("aria-live"), "polite");

    // Bold switches on and off, the button says which, and so does the reader.
    let count = await rev(page);
    await select(page, 0, 5);
    await page.keyboard.press("Control+b");
    await revIs(page, ++count);
    await page.locator('#richBold[aria-pressed="true"]').waitFor();
    await page.waitForFunction(() => document.querySelector("#richAnnounce")?.textContent?.includes("Bold on"));
    assert.equal(await said(), "Bold on");
    await at(page, 0, "Alpha beta");
    // Under an Arabic layout Ctrl and the key marked B give "لا": still bold.
    await select(page, 0, 5);
    await overlay(page).dispatchEvent("keydown", { key: "لا", code: "KeyB", ctrlKey: true, bubbles: true, cancelable: true });
    await revIs(page, ++count);
    await page.locator('#richBold[aria-pressed="false"]').waitFor();
    assert.equal(await said(), "Bold off");
    await at(page, 0, "Alpha beta");
    // The toolbar button toggles the same way, and gives the keyboard back.
    await select(page, 6, 10);
    await bold.click();
    await revIs(page, ++count);
    await page.locator('#richBold[aria-pressed="true"]').waitFor();
    await page.locator("#caretOverlay:focus").waitFor();
    await at(page, 0, "Alpha beta");
    // The button follows the caret.
    await select(page, 2);
    await page.keyboard.press("ArrowRight");
    await page.locator('#richBold[aria-pressed="false"]').waitFor();
    await select(page, 8);
    await page.keyboard.press("ArrowRight");
    await page.locator('#richBold[aria-pressed="true"]').waitFor();

    // Typing is undone a word at a time, as in Word, not a key at a time.
    await selectEnd(page);
    await page.keyboard.type(" gamma delta");
    await nodeIs(page, 0, "Alpha beta gamma delta");
    await at(page, 0, "Alpha beta gamma delta");
    await page.keyboard.press("Control+z");
    await nodeIs(page, 0, "Alpha beta gamma ");
    await at(page, 0, "Alpha beta gamma ");
    // A pause ends a run too.
    await selectEnd(page);
    await page.keyboard.type("ab");
    await page.waitForTimeout(1300);
    await page.keyboard.type("cd");
    await nodeIs(page, 0, "Alpha beta gamma abcd");
    await at(page, 0, "Alpha beta gamma abcd");
    await page.keyboard.press("Control+z");
    await nodeIs(page, 0, "Alpha beta gamma ab");
    await at(page, 0, "Alpha beta gamma ab");
    // The browser's own undo, from its menu, is the document's too.
    count = await rev(page);
    await overlay(page).evaluate(el => el.dispatchEvent(
      new InputEvent("beforeinput", { inputType: "historyUndo", bubbles: true, cancelable: true })));
    await revIs(page, ++count);
    await nodeIs(page, 0, "Alpha beta gamma ");
    // Under an Arabic layout Ctrl and the keys marked Y and Z redo and undo.
    await at(page, 0, "Alpha beta gamma ");
    await overlay(page).dispatchEvent("keydown", { key: "غ", code: "KeyY", ctrlKey: true, bubbles: true, cancelable: true });
    await revIs(page, ++count);
    await nodeIs(page, 0, "Alpha beta gamma ab");
    await at(page, 0, "Alpha beta gamma ab");
    await overlay(page).dispatchEvent("keydown", { key: "ئ", code: "KeyZ", ctrlKey: true, bubbles: true, cancelable: true });
    await revIs(page, ++count);
    await nodeIs(page, 0, "Alpha beta gamma ");

    // Shortcuts of the shell work under an Arabic layout: Ctrl and the key marked S.
    await at(page, 0, "Alpha beta gamma ");
    await page.locator("#enginePanel[data-engine-saved=\"true\"]").waitFor();
    await page.locator("#btnSaveTop:not([disabled])").waitFor();
    const [download] = await Promise.all([
      page.waitForEvent("download"),
      overlay(page).dispatchEvent("keydown", { key: "س", code: "KeyS", ctrlKey: true, bubbles: true, cancelable: true }),
    ]);
    assert.equal(await download.failure(), null);
    // Saving is said politely: here, as a download.
    await page.waitForFunction(
      wanted => document.querySelector("#statusFile")?.textContent?.includes(wanted), locales.en.toastDownloadOffered);
    assert.equal(await page.locator("footer.statusbar").getAttribute("aria-live"), "polite");

    // With no word at the caret, Ctrl+B waits for the text typed next, as in Word.
    await overlay(page).focus();
    await at(page, 0, "Alpha beta gamma ");
    await selectEnd(page);
    await page.keyboard.press("ArrowLeft");
    await page.keyboard.press("ArrowRight");
    const before = await bold.getAttribute("aria-pressed");
    const after = before === "true" ? "false" : "true";
    count = await rev(page);
    await page.keyboard.press("Control+b");
    await page.locator(`#richBold[aria-pressed="${after}"]`).waitFor();
    assert.equal(await said(), after === "true" ? "Bold on" : "Bold off");
    assert.equal(await rev(page), count, "nothing is formatted yet");
    await page.keyboard.type("x");
    await revIs(page, ++count);
    await nodeIs(page, 0, "Alpha beta gamma x");
    await at(page, 0, "Alpha beta gamma x");
    // The engine wrote it that way: the button says so after the caret moves.
    await selectEnd(page);
    await page.keyboard.press("ArrowLeft");
    await page.keyboard.press("ArrowRight");
    await page.locator(`#richBold[aria-pressed="${after}"]`).waitFor();
    // Moving the caret forgets a switch nothing was typed with.
    await page.keyboard.press("Control+b");
    await page.locator(`#richBold[aria-pressed="${before}"]`).waitFor();
    await page.keyboard.press("ArrowLeft");
    await page.keyboard.press("ArrowRight");
    await page.locator(`#richBold[aria-pressed="${after}"]`).waitFor();
    assert.equal(await rev(page), count);

    // Lists: Tab goes a level deeper, Shift+Tab back, and the keyboard stays.
    await overlay(page).focus();
    await selectEnd(page);
    await page.keyboard.press("ArrowDown");
    await page.locator('#caretOverlay[data-block="1"][aria-busy="false"]').waitFor();
    const item = await overlay(page).inputValue();
    // The number is drawn by the engine. It is not text, so it is not in the text box.
    assert.equal(item, "Item");
    const numbered2 = () => page.locator("#engine-node-2").textContent().then(text => (text ?? "").trim());
    assert.equal(await numbered2(), "2.");
    count = await rev(page);
    await selectEnd(page);
    await page.keyboard.press("Tab");
    await revIs(page, ++count);
    await page.locator("#caretOverlay:focus").waitFor();
    assert.equal(await said(), "List level 2");
    await at(page, 1, item);
    // The list is numbered again at once: the next item is now the first of its level.
    await page.waitForFunction(() => document.querySelector("#engine-node-2")?.textContent?.trim() === "1.");
    await selectEnd(page);
    await page.keyboard.press("Shift+Tab");
    await revIs(page, ++count);
    assert.equal(await said(), "List level 1");
    await at(page, 1, item);
    await page.waitForFunction(() => document.querySelector("#engine-node-2")?.textContent?.trim() === "2.");
    // At the first level Shift+Tab leaves the text, as anywhere on a page.
    await page.keyboard.press("Shift+Tab");
    await page.waitForFunction(() => document.activeElement?.id !== "caretOverlay");
    assert.equal(await rev(page), count);

    // Enter inside an item starts the next item, numbered, and the ones after it
    // count on, as in Word.
    const trimmed = (block: number) => page.locator("#engine-node-" + block).textContent().then(t => (t ?? "").trim());
    await overlay(page).focus();
    await at(page, 1, item);
    await select(page, item.length - "em".length);
    await page.keyboard.press("Enter");
    await revIs(page, ++count);
    await at(page, 2, item.slice(0, item.length - "Item".length).replace("1", "2") + "em");
    assert.match(await trimmed(1), /^1\.\s+It$/);
    assert.equal(await trimmed(3), "3.");
    assert.deepEqual(await selection(page), [item.length - "Item".length, item.length - "Item".length]);
    // Backspace after its marker takes it out of the list; again, it joins the item
    // before, and the list counts as it did.
    await page.keyboard.press("Backspace");
    await revIs(page, ++count);
    await at(page, 2, "em");
    assert.equal(await trimmed(3), "2.");
    await page.keyboard.press("Backspace");
    await revIs(page, ++count);
    await at(page, 1, item);
    assert.deepEqual(await selection(page), [item.length - 2, item.length - 2]);
    assert.equal(await trimmed(2), "2.");

    // Enter in the empty item ends the list there.
    await overlay(page).focus();
    await at(page, 1);
    await selectEnd(page);
    await page.keyboard.press("ArrowDown");
    await page.locator('#caretOverlay[data-block="2"][aria-busy="false"]').waitFor();
    await selectEnd(page);
    await page.keyboard.press("Enter");
    await revIs(page, ++count);
    await at(page, 2, "");
    assert.equal(await said(), "Not in a list");
    assert.equal(await page.locator("#engineSemantics > p").count(), 4, "no paragraph was added");
    // Backspace right after a marker takes the item out of its list.
    await page.keyboard.press("ArrowUp");
    await at(page, 1, item);
    await select(page, item.length - "Item".length);
    await page.keyboard.press("Backspace");
    await revIs(page, ++count);
    await at(page, 1, "Item");
    assert.equal(await page.locator("#engineSemantics > p").count(), 4, "nothing was joined");

    assert.doesNotMatch(log.join("\n"), secrets);
  });

  test(name + " exposes one textbox, a named toolbar and the mode to assistive technology", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page } = await open(browser, origin);

    for (const lang of ["en", "ar"] as const) {
      await setLang(page, lang);
      for (const width of [390, 1280]) {
        await page.setViewportSize({ width, height: 720 });
        await openFile(page, "first.docx", docx(paragraph("First") + paragraph("Second")));
        await rich(page, { use: "editing" });
        await still(page);
        const canvas = page.locator("#engineCanvas");
        const before = (await canvas.boundingBox())!;
        await save(page);
        await page.locator("#retryDownload").waitFor();
        assert.equal((await canvas.boundingBox())!.y, before.y);
        await closeDocument(page);
      }
    }
    await setLang(page, "en");

    // The engine keeps tracked changes in the file, so such a document is edited.
    await openFile(page, fixture.docxFilename, trackedChanges());
    await rich(page, { use: "editing" });
    await closeDocument(page);

    // An OpenDocument text is only read: no overlay, no toolbar.
    await openFile(page, odtFilename, openDocument());
    await presented(page, { rich: "false", use: "reading" });
    assert.equal((await page.locator("#engineMode").innerText()).trim(), locales.en.richModeReading);
    assert.equal(await page.getByRole("textbox").count(), 1);
    assert.equal(await page.getByRole("textbox").getAttribute("id"), "editorSurface");
    assert.equal(await page.locator("#editorSurface").evaluate((el: HTMLTextAreaElement) => el.readOnly), true);
    assert.equal(await page.getByRole("toolbar", { name: locales.en.richToolbarLabel }).count(), 0);
    assert.equal(await page.locator("#caretOverlay").isVisible(), false);
    await closeDocument(page);

    await openFile(page, fixture.docxFilename, twoPages());
    await rich(page, { use: "editing" });
    // The caret goes to the first paragraph by itself, and the one textbox is named for it.
    assert.equal(await page.getByRole("textbox").count(), 1);
    await page.getByRole("textbox", { name: "Paragraph 1 of 72", exact: true }).waitFor();
    assert.equal(await page.getByRole("textbox").count(), 1);
    await overlay(page).focus();
    await at(page, 0, fixture.mixedLine);

    const tree = await page.locator("#enginePanel").ariaSnapshot();
    assert.equal((tree.match(/- textbox/g) ?? []).length, 1, tree);
    assert.match(tree, /- textbox "Paragraph 1 of 72"/);
    assert.match(tree, /- toolbar "Formatting"/);
    for (const key of ["richBold", "richItalic", "richUnderline", "richClearFormat", "richUndo", "richRedo"]) {
      assert.ok(tree.includes(`- button "${locales.en[key]}"`), key + "\n" + tree);
    }
    assert.equal(await overlay(page).getAttribute("aria-multiline"), "true");
    assert.equal(await page.getByRole("toolbar", { name: "Formatting" }).getAttribute("aria-controls"), "caretOverlay");
    // The toolbar is one tab stop.
    const stops = await page.locator("#richToolbar button").evaluateAll(
      nodes => nodes.filter(node => (node as HTMLElement).tabIndex === 0).map(node => node.id));
    assert.deepEqual(stops, ["richBold"]);
    // Tab comes back to the button used last.
    const stop = () => page.locator("#richToolbar button").evaluateAll(
      nodes => nodes.filter(node => (node as HTMLElement).tabIndex === 0).map(node => node.id));
    await page.locator("#richBold").focus();
    await page.keyboard.press("ArrowRight");
    await page.keyboard.press("ArrowRight");
    await page.locator("#richUnderline:focus").waitFor();
    assert.deepEqual(await stop(), ["richUnderline"]);
    await page.locator("#richRedo").dispatchEvent("click");
    assert.deepEqual(await stop(), ["richRedo"]);
    // The whole page has the one textbox too.
    assert.equal(await page.getByRole("textbox").count(), 1);

    // In Arabic the names follow, with Western digits, and the paragraph is kept.
    await setLang(page, "ar");
    assert.equal(await page.getByRole("textbox", { name: "الفقرة 1 من 72", exact: true }).count(), 1);
    assert.equal(await page.getByRole("toolbar", { name: locales.ar.richToolbarLabel }).count(), 1);
    assert.equal(await overlay(page).inputValue(), fixture.mixedLine);
    assert.equal(await overlay(page).getAttribute("data-block"), "0");
    await overlay(page).focus();
    await selectEnd(page);
    await page.keyboard.press("ArrowDown");
    await at(page, 1, fixture.latinLine);
    assert.equal(await page.getByRole("textbox", { name: "الفقرة 2 من 72", exact: true }).count(), 1);
    assert.equal((await page.locator("#engineMode").innerText()).trim(), locales.ar.richModeEditing);

    // On a phone no paragraph is chosen before a tap: the one textbox is named for the document.
    const { page: phone } = await open(browser, origin);
    await fingers(phone);
    await openFile(phone, fixture.docxFilename, twoPages());
    await rich(phone, { use: "editing" });
    assert.equal(await phone.getByRole("textbox").count(), 1);
    assert.equal(await phone.getByRole("textbox", { name: locales.en.richSurfaceLabel, exact: true }).count(), 1);
    await overlay(phone).focus();
    await phone.getByRole("textbox", { name: "Paragraph 1 of 72", exact: true }).waitFor();
    assert.equal(await phone.getByRole("textbox").count(), 1);
  });
}

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  test(name + " Nosos: digits stay in the document, and another app asks before an edited file goes", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page } = await open(browser, origin);
    await openFile(page, fixture.docxFilename, twoPages());
    await rich(page, { generation: "1", rev: "0" });
    const filename = await page.locator("#docFilename").innerText();

    // Digits typed in the document are text, not app keys.
    await overlay(page).focus();
    await at(page, 0, fixture.mixedLine);
    await selectEnd(page);
    await page.keyboard.press("ArrowDown");
    await at(page, 1, fixture.latinLine);
    await select(page, 0);
    await page.keyboard.type("123");
    await nodeIs(page, 1, "123" + fixture.latinLine);
    await revIs(page, 3);
    // With nothing focused a digit still does not start another app while a file is open.
    await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
    for (const digit of ["1", "2", "3", "4", "5"]) await page.keyboard.press(digit);
    await page.waitForTimeout(300);
    assert.equal(await page.locator("#docFilename").innerText(), filename);
    assert.ok(await page.locator("#editorView.active").isVisible());
    await revIs(page, 3);

    // Ctrl+S saves from the open command palette, and the browser does not save the page.
    await page.evaluate(() => {
      const seen: boolean[] = [];
      (window as unknown as { __kept: boolean[] }).__kept = seen;
      window.addEventListener("keydown", ev => {
        if (ev.key === "s") seen.push(ev.defaultPrevented);
      });
    });
    const kept = () => page.evaluate(() => (window as unknown as { __kept: boolean[] }).__kept);
    let downloads = 0;
    page.on("download", () => downloads++);
    await page.locator("#commandField").click();
    await page.locator("#commandInput:focus").waitFor();
    await Promise.all([page.waitForEvent("download"), page.keyboard.press("Control+s")]);
    await page.locator("#commandInput").waitFor({ state: "detached" });
    assert.deepEqual(await kept(), [true]);

    // Another app asks first; staying keeps the edit.
    await page.locator("#commandField").click();
    await page.getByRole("option", { name: /Jadawel|جداول/ }).click();
    await page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"]').waitFor();
    // While that is asked nothing is saved, and it says what to do first.
    await page.keyboard.press("Control+s");
    await page.waitForFunction(
      wanted => document.querySelector("#toast.show")?.textContent?.trim() === wanted, locales.en.saveAnswerFirst);
    assert.deepEqual(await kept(), [true, true]);
    assert.equal(downloads, 1);
    await page.locator("#btnStay").click();
    assert.equal(await page.locator("#docFilename").innerText(), filename);
    // A key held down saves once. The browser gets none of the repeats either.
    await page.keyboard.down("Control");
    const held = page.waitForEvent("download");
    for (let i = 0; i < 4; i++) await page.keyboard.down("s");
    await page.keyboard.up("s");
    await page.keyboard.up("Control");
    await held;
    await page.waitForTimeout(300);
    assert.equal(downloads, 2, "one save, one file");
    assert.deepEqual(await kept(), Array(6).fill(true));
    await nodeIs(page, 1, "123" + fixture.latinLine);

    // Closing asks too, and discarding closes.
    await page.locator("#btnCloseDoc").click();
    await page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"]').waitFor();
    await page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"] .btn-primary').click();
    await page.locator("#btnOpenTop:focus").waitFor();
  });
}

/** The parts of a package with some replaced or added. */
function repacked(archive: Buffer, changes: Record<string, string | ((old: string) => string)>): Buffer {
  const parts = unzip(archive);
  for (const [name, change] of Object.entries(changes)) {
    parts.set(name, Buffer.from(typeof change === "string" ? change : change(parts.get(name)!.toString("utf8"))));
  }
  return zip([...parts]);
}

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  for (const lang of ["en", "ar"] as const) {
    const s = locales[lang];
    const text = lang === "ar" ? fixture.base : "Written elsewhere";

    test(`${name} ${lang} a save the engine refuses says why and keeps the text on the page`, async t => {
      const { origin } = await serve(t);
      const browser = await engine.launch();
      t.after(() => browser.close());
      const { page } = await open(browser, origin);
      await setLang(page, lang);
      // A valid file whose root gives the prefix `w` to something else.
      const original = repacked(docx(paragraph(text, lang === "ar")), {
        "word/document.xml": xml => xml.replaceAll("<w:", "<x:").replaceAll("</w:", "</x:")
          .replace("xmlns:w=", 'xmlns:w="urn:example:other" xmlns:x='),
      });
      await openFile(page, "elsewhere.docx", original);
      await rich(page);
      await overlay(page).focus();
      await at(page, 0, text);
      await selectEnd(page);
      await page.keyboard.insertText("X");
      await nodeIs(page, 0, text + "X");

      const says = (selector: string) => page.waitForFunction(
        ([id, wanted]) => document.querySelector(id)?.textContent?.includes(wanted),
        [selector, s.richSaveRefused] as const);
      await says("#toast");
      await says("#tip-save-top");
      // Saving is not greyed out without a word: it says the reason again, and makes no file.
      const files: string[] = [];
      page.on("download", file => files.push(file.suggestedFilename()));
      await page.locator("#btnSaveTop:not([disabled])").click();
      await says("#toast");
      await page.locator("#enginePanel[data-engine-saved=\"false\"]").waitFor();
      assert.deepEqual(files, []);
      await nodeIs(page, 0, text + "X");
      assert.equal(await overlay(page).inputValue(), text + "X");

      // Scrolling and drawing the page again is no reason to write the whole file again.
      // An edit is, and so was the press on Save.
      await still(page);
      await page.evaluate(() => {
        const w = window as unknown as { asked: number };
        w.asked = 0;
        const post = Worker.prototype.postMessage as (...args: unknown[]) => void;
        Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
          w.asked++;
          post.apply(this, args);
        } as typeof Worker.prototype.postMessage;
      });
      const asked = () => page.evaluate(() => (window as unknown as { asked: number }).asked);
      await page.locator("#engineCanvas").hover();
      for (const by of [200, -200, 200, -200]) {
        await page.mouse.wheel(0, by);
        await still(page);
      }
      const drawn = await asked();
      assert.ok(drawn > 0, "the page was drawn again");
      // Longer than the pause after which the file is written.
      await page.waitForTimeout(1500);
      assert.equal(await asked(), drawn, "nothing is asked of the engine while nothing happens");

      // Without the edit the file can be saved again, as it came.
      await page.locator("#richUndo").click();
      await nodeIs(page, 0, text);
      assert.deepEqual((await save(page)).bytes, original);
    });

    test(`${name} ${lang} a signed and a restricted file open for reading and say why`, async t => {
      const { origin } = await serve(t);
      const browser = await engine.launch();
      t.after(() => browser.close());
      const { page } = await open(browser, origin);
      await setLang(page, lang);
      const main = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
      const plain = docx(paragraph(text, lang === "ar"));
      const signed = repacked(plain, {
        "_xmlsignatures/sig1.xml": '<Signature xmlns="http://www.w3.org/2000/09/xmldsig#"/>',
      });
      const restricted = repacked(plain, {
        "word/settings.xml": `<w:settings xmlns:w="${main}"><w:documentProtection w:edit="readOnly" w:enforcement="1"/></w:settings>`,
      });
      for (const [file, reason] of [[signed, s.richHeldSigned], [restricted, s.richHeldRestricted]] as const) {
        const release = await holdWorker(page);
        await openFile(page, "agreement.docx", file);
        await page.locator('#enginePanel[data-word-pending="true"]').waitFor({state:"attached"});
        assert.equal(await page.locator("#richToolbar").isVisible(), false);
        assert.equal(await page.locator("#caretOverlay").isVisible(), false);
        assert.equal(await page.locator("#caretOverlay:focus").count(), 0);
        await release();
        await presented(page, { rich: "false", use: "reading" });
        await page.waitForFunction(
          wanted => document.querySelector("#engineMode")?.textContent?.trim() === wanted, reason);
        assert.equal(await page.locator("#caretOverlay").isVisible(), false);
        await nodeIs(page, 0, text);
        await page.locator("#btnSaveTop:not([disabled])").waitFor();
        const [copy] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
        assert.deepEqual(readFileSync(await copy.path()), file);
        await closeDocument(page);
      }

      // Typed before the engine has said so, it is shown, and never said to be saved.
      const broken = repacked(plain, { "word/document.xml": "<w:document" });
      let downloads = 0;
      page.on("download", () => downloads++);
      for (const [file, what] of [[signed, "signed"], [restricted, "restricted"], [broken, "broken"]] as const) {
        const release = await holdWorker(page);
        await openFile(page, "agreement.docx", file);
        if (what === "broken") await page.locator("#caretOverlay:focus").waitFor();
        else await page.locator('#enginePanel[data-word-pending="true"]').waitFor({ state: "attached" });
        if (what === "broken") await page.keyboard.type(text);
        else await drive(page, [{ kind: "input", value: text }]);
        await page.keyboard.press("Control+s");
        await release();
        await page.locator("#draftReview").waitFor({ state: "visible" });
        assert.equal(await page.locator("#draftText").textContent(), text, what);
        await page.waitForFunction(
          wanted => document.querySelector("#toast.show")?.textContent?.trim() === wanted,
          (what === "broken" ? s.richNotOpened : s.richUnopened) + " " + s.saveFailed);
        assert.equal(await page.locator("#draftApply").isDisabled(), true, what);
        assert.equal(await page.locator("#caretOverlay").isVisible(), false, what);
        await page.waitForTimeout(300);
        assert.equal(downloads, 0, what + ": no file without the text");
        await page.locator("#draftDiscard").click();
        await page.locator("#draftReview").waitFor({ state: "hidden" });
        await closeDocument(page);
      }

      // A word that is still composed then is over. The page can save and close as before.
      for (const [file, what] of [[signed, "signed"], [broken, "broken"]] as const) {
        const release = await holdWorker(page);
        await openFile(page, "agreement.docx", file);
        if (what === "broken") await page.locator("#caretOverlay:focus").waitFor();
        else await page.locator('#enginePanel[data-word-pending="true"]').waitFor({ state: "attached" });
        await drive(page, [{ kind: "start" }, { kind: "input", value: text, composing: true }]);
        await release();
        await page.locator("#draftReview").waitFor({ state: "visible" });
        assert.equal(await page.locator("#draftText").textContent(), text, what);
        // Some browsers tell of the end of the word only now, and of the word once more.
        await setValue(page, text);
        await drive(page, [{ kind: "end" }, { kind: "input", value: text }, { kind: "end" }]);
        assert.equal(await page.locator("#draftText").textContent(), text, what + ": it is there once");
        // And at last with a space behind it, which is new.
        await setValue(page, text + " ");
        await drive(page, [{ kind: "end" }]);
        assert.equal(await page.locator("#draftText").textContent(), text + " ", what + ": only the space is new");
        await setValue(page, text);
        await drive(page, [{ kind: "input", value: text }]);
        assert.equal(await page.locator("#draftText").textContent(), text + " ", what + ": the plain word is not new");
        await page.locator("#draftDiscard").click();
        await page.locator("#draftReview").waitFor({ state: "hidden" });
        // One more space alone is nothing to ask about.
        await setValue(page, text + "  ");
        await drive(page, [{ kind: "end" }, { kind: "input", value: text + "  " }]);
        await page.waitForTimeout(100);
        assert.equal(await page.locator("#draftReview").isVisible(), false, what);
        await page.locator("#btnSaveTop:not([disabled])").waitFor();
        const [copy] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
        assert.deepEqual(readFileSync(await copy.path()), file, what);
        await closeDocument(page);
      }
    });
  }
}
