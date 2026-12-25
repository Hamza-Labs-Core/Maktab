/**
 * A document is typed on its page, as in Word: a press anywhere puts the caret in the
 * nearest line, the engine draws every letter, and a selection can go over anything.
 * In all three engines, in English and in Arabic.
 *
 * The caret, the selection and the text box are the shell's. The text is always the
 * engine's picture, so what is typed is looked for in the paragraphs the engine reports,
 * in the picture and in the saved file.
 */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { chromium, firefox, webkit } from "playwright";
import {
  at, caretBox, documentXml, drive, locales, nodeIs, overlay, paragraph, paragraphs, picture, rev, revIs, save, select, selectEnd,
  selection, still, table, textOf, twoPages,
} from "./nosos-kit.ts";
import { words, other, long, start, press, key, block, drag } from "./nosos-typing-kit.ts";

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  for (const lang of ["en", "ar"] as const) {
    const rtl = lang === "ar";
    const word = words[lang];

    test(`${name} ${lang} a press anywhere puts the caret in the nearest line and makes nothing`, async t => {
      const body = paragraph(long(word), rtl) + paragraph("", rtl) + paragraph(word, rtl);
      const { page, canvas } = await start(t, engine, body, lang);
      const before = await paragraphs(page);
      await overlay(page).focus();
      await at(page, 0, long(word));
      const first = await caretBox(page);
      await key(page, "ArrowDown");
      const second = await caretBox(page);
      const line = second.y - first.y;
      assert.ok(line > 8, "one line down");
      const middle = second.y + second.height / 2;

      // In the margins: the start and the end of the line beside it.
      const margins = [canvas.x + 20, canvas.x + canvas.width - 20];
      const [startSide, endSide] = rtl ? margins.reverse() : margins;
      await press(page, startSide, middle);
      const from = await selection(page);
      assert.equal(from[0], from[1]);
      assert.ok(Math.abs((await caretBox(page)).y - second.y) < 2, "the same line");
      await key(page, "Home");
      assert.deepEqual(await selection(page), from);
      await press(page, endSide, middle);
      const to = await selection(page);
      assert.ok(to[0] > from[0]);
      assert.ok(Math.abs((await caretBox(page)).y - second.y) < 2, "the same line");
      await key(page, "End");
      assert.deepEqual(await selection(page), to);

      // Left and right of a short line, its two ends. Under the text, the end of it.
      await press(page, canvas.x + canvas.width / 2, canvas.y + canvas.height - 30);
      await at(page, 2, word);
      assert.deepEqual(await selection(page), [word.length, word.length]);
      const last = await caretBox(page);
      await press(page, startSide, last.y + last.height / 2);
      assert.deepEqual(await selection(page), [0, 0]);
      await press(page, endSide, last.y + last.height / 2);
      assert.deepEqual(await selection(page), [word.length, word.length]);

      // The empty paragraph is a line. Between two lines the nearer one is taken.
      await key(page, "ArrowUp");
      await at(page, 1, "");
      const empty = await caretBox(page);
      await press(page, canvas.x + canvas.width / 2, last.y + last.height / 2);
      await press(page, canvas.x + canvas.width / 2, empty.y + empty.height / 2);
      await at(page, 1, "");
      await press(page, canvas.x + canvas.width / 2, (empty.y + empty.height + last.y) / 2);
      assert.ok([1, 2].includes(await block(page)));
      await press(page, canvas.x + canvas.width / 2, canvas.y + 10);
      assert.equal(await block(page), 0);

      // No press changed the document.
      assert.equal(await rev(page), 0);
      assert.deepEqual(await paragraphs(page), before);
      // Nothing of the text box is seen: no box, no outline, no letters of its own.
      const look = await overlay(page).evaluate(el => {
        const style = getComputedStyle(el);
        return [style.opacity, style.outlineStyle, el.getBoundingClientRect().width <= 1];
      });
      assert.deepEqual(look, ["0", "none", true]);
    });

    test(`${name} ${lang} text typed in the middle of a paragraph flows on and moves what is below`, async t => {
      const { page } = await start(t, engine, paragraph(long(word), rtl) + paragraph(word, rtl), lang);
      await overlay(page).focus();
      await at(page, 0, long(word));
      const first = await caretBox(page);
      // From one line to the next. The height of the caret does not say it: a caret can be
      // exactly as high as its line, and then a text one line further down is not below
      // the end of the caret, but at it.
      await key(page, "ArrowDown");
      const line = (await caretBox(page)).y - first.y;
      assert.ok(line > 8, `one line down: ${line}`);
      await key(page, "Control+End");
      await at(page, 1, word);
      const below = await caretBox(page);
      await key(page, "Control+Home");
      await at(page, 0);
      await key(page, "End");
      const [cut] = await selection(page);
      const typed = ` ${other[lang]}`.repeat(20);
      await page.keyboard.type(typed);
      const text = long(word).slice(0, cut) + typed + long(word).slice(cut);
      await nodeIs(page, 0, text);
      await at(page, 0, text);
      assert.deepEqual(await selection(page), [cut + typed.length, cut + typed.length]);
      const caret = await caretBox(page);
      assert.ok(caret.y >= first.y + line - 1,
        `the caret went to the next line with the text: ${first.y}, then ${caret.y}, a line is ${line}`);
      await key(page, "Control+End");
      await at(page, 1, word);
      const moved = (await caretBox(page)).y;
      assert.ok(moved >= below.y + line - 1,
        `the paragraph below moved down: ${below.y}, then ${moved}, a line is ${line}`);
      assert.deepEqual(await paragraphs(page), [text, word]);
    });

    test(`${name} ${lang} the page looks the same while typing and after`, async t => {
      const { page, canvas } = await start(t, engine, paragraph(word, rtl) + paragraph("", rtl), lang);
      await overlay(page).focus();
      await at(page, 0, word);
      await key(page, "End");
      const clean = await picture(page);
      await page.keyboard.type(` ${other[lang]} 12`);
      await at(page, 0, `${word} ${other[lang]} 12`);
      await still(page);
      const typing = await picture(page);
      assert.notEqual(typing, clean);
      // To another paragraph, and then out of the document.
      await press(page, canvas.x + canvas.width / 2, canvas.y + canvas.height - 30);
      await at(page, 1, "");
      await still(page);
      assert.ok(await picture(page) === typing, "leaving the paragraph changes nothing");
      await page.locator("#richBold").focus();
      await still(page);
      assert.ok(await picture(page) === typing, "leaving the document changes nothing");

      // A word being composed is on the page, underlined, and is the document's when done.
      await overlay(page).focus();
      await page.waitForTimeout(100);
      const base = await overlay(page).inputValue();
      assert.equal(base, "");
      await drive(page, [{ kind: "start" }, { kind: "input", value: word, composing: true }]);
      await page.waitForFunction(old =>
        (document.querySelector("#engineCanvas") as HTMLCanvasElement).toDataURL() !== old, typing);
      await still(page);
      const composing = await picture(page);
      assert.equal(await page.locator("#engine-node-1").textContent(), "", "it is not in the document yet");
      await drive(page, [{ kind: "end" }]);
      await nodeIs(page, 1, word);
      await still(page);
      const done = await picture(page);
      assert.ok(done !== composing, "the line under it is gone");
      // Undone, the page is as it was.
      await key(page, "Control+z");
      await nodeIs(page, 1, "");
      await still(page);
      assert.ok(await picture(page) === typing);
    });

    test(`${name} ${lang} everything acts on a selection over several paragraphs`, async t => {
      const texts = [`${word} 1 ${word}`, `${word} 2 ${word}`, `${word} 3 ${word}`, `${word} 4`];
      const { page, canvas } = await start(t, engine, texts.map(text => paragraph(text, rtl)).join(""), lang);
      const measure = async () => {
        const found: number[] = [];
        await key(page, "Control+Home");
        for (let index = 0; index < 4; index++) {
          await at(page, index, texts[index]);
          const box = await caretBox(page);
          found.push(box.y + box.height / 2);
          await key(page, "ArrowDown");
        }
        return found;
      };
      await overlay(page).focus();
      await at(page, 0, texts[0]);
      let lines = await measure();
      const margins = [canvas.x + 20, canvas.x + canvas.width - 20];
      const [startSide, endSide] = rtl ? margins.reverse() : margins;
      const marks = () => page.locator("#docSelection").getAttribute("d");

      // Dragged from the first paragraph to the end of the third.
      await drag(page, [startSide, lines[0]], [endSide, lines[2]]);
      assert.equal(await block(page), 2);
      assert.ok(((await marks())!.match(/M/g) ?? []).length >= 3, "three lines are marked");
      assert.equal(await page.locator("#docCaret").isVisible(), false);
      let count = await rev(page);
      await page.keyboard.press("Control+b");
      await revIs(page, ++count);
      await still(page);
      await page.locator('#richBold[aria-pressed="true"]').waitFor();
      const bold = documentXml((await save(page)).bytes);
      assert.equal((bold.match(/<w:b\/>|<w:b w:val="1"\/>/g) ?? []).length, 3, bold);
      await page.locator("#richClear").click();
      await revIs(page, ++count);
      await still(page);
      await page.locator('#richBold[aria-pressed="false"]').waitFor();
      assert.doesNotMatch(documentXml((await save(page)).bytes), /<w:b\/>/);

      // Typed over, and taken back in one step.
      await page.keyboard.type("x");
      await nodeIs(page, 0, "x");
      await still(page);
      assert.deepEqual(await paragraphs(page), ["x", texts[3]]);
      await key(page, "Control+z");
      await nodeIs(page, 0, texts[0]);
      await still(page);
      assert.deepEqual(await paragraphs(page), texts);

      // Without its formatting a paragraph has the spacing of a new document. This file says
      // none, so its lines were closer together before: they are somewhere else now.
      lines = await measure();

      // Copied and pasted at the end: as many paragraphs.
      await press(page, startSide, lines[1]);
      await page.keyboard.down("Shift");
      await press(page, endSide, lines[2]);
      await page.keyboard.up("Shift");
      await still(page);
      // What the browser had on its clipboard, for the message if this fails.
      await page.evaluate(() => {
        const seen: string[] = [];
        (window as unknown as { seen: string[] }).seen = seen;
        for (const kind of ["copy", "paste"] as const) {
          document.addEventListener(kind, ev =>
            seen.push(`${kind} ${ev.defaultPrevented} ${JSON.stringify(ev.clipboardData?.getData("text/plain"))}`));
        }
      });
      const clipboard = () => page.evaluate(() => (window as unknown as { seen: string[] }).seen);
      count = await rev(page);
      await page.keyboard.press("Control+c");
      const two = `${texts[1]}\n${texts[2]}`;
      t.diagnostic(`${name} ${lang} copied: ${(await clipboard()).join("; ")}`);
      await press(page, endSide, lines[3]);
      assert.deepEqual([await block(page), ...await selection(page)], [3, texts[3].length, texts[3].length],
        (await clipboard()).join("; "));
      await page.keyboard.press("Control+v");
      await page.waitForFunction(() => (window as unknown as { seen: string[] }).seen.length > 1);
      // Some systems end lines their own way.
      const seen = (await clipboard()).map(line => line.replaceAll("\\r\\n", "\\n"));
      assert.equal(seen[1], `paste true ${JSON.stringify(two)}`, seen.join("; "));
      await revIs(page, ++count);
      await still(page);
      assert.deepEqual(await paragraphs(page),
        [texts[0], texts[1], texts[2], texts[3] + texts[1], texts[2]], seen.join("; "));
      await key(page, "Control+z");
      await still(page);
      assert.deepEqual(await paragraphs(page), texts);

      // Enter, Delete, Backspace and cut.
      const over = async (what: string, result: string[]) => {
        await press(page, startSide, lines[1]);
        await page.keyboard.press("Shift+ArrowDown");
        await key(page, "Shift+End");
        await still(page);
        await key(page, what);
        await still(page);
        assert.deepEqual(await paragraphs(page), result, what);
        await key(page, "Control+z");
        await still(page);
        assert.deepEqual(await paragraphs(page), texts, "undone: " + what);
      };
      await over("Enter", [texts[0], "", "", texts[3]]);
      await over("Delete", [texts[0], "", texts[3]]);
      await over("Backspace", [texts[0], "", texts[3]]);
      await over("Control+x", [texts[0], "", texts[3]]);

      // Twice a word, three times the paragraph, Ctrl+A everything.
      // Just inside the first letter: how wide the margin is, is for the file to say. The
      // press was once counted from a margin of an inch, and met the number after a word as
      // short as the Arabic one.
      await press(page, startSide, lines[1]);
      await still(page);
      assert.deepEqual(await selection(page), [0, 0]);
      const inWord = (await caretBox(page)).x + (rtl ? -5 : 5);
      await press(page, inWord, lines[1], { clickCount: 2 });
      await still(page);
      assert.equal(texts[1].slice(...(await selection(page) as [number, number])).trim(), word);
      await press(page, inWord, lines[1], { clickCount: 3 });
      await still(page);
      assert.deepEqual(await selection(page), [0, texts[1].length]);
      await key(page, "Control+a");
      await still(page);
      await page.keyboard.type("all");
      await nodeIs(page, 0, "all");
      await still(page);
      assert.deepEqual(await paragraphs(page), ["all"]);
    });

    test(`${name} ${lang} a cell of a table is typed in, and Tab goes through the table`, async t => {
      const rows: [string, boolean][][] = [[[`${word} Shed`, rtl], ["B1", false]], [["C1", false], ["D1", false]]];
      // Latin text in both, so that it starts at the left and going down leads into the
      // first column. An Arabic one starts at the right also where the file does not say
      // so, here and in the desktop app, and the second column is under it.
      const body = paragraph("Start") + table(rows) + paragraph("After");
      const { page } = await start(t, engine, body, lang);
      const cell = (value: string) => page.locator(`#caretOverlay[data-cell="${value}"][aria-busy="false"]`).waitFor();
      const holds = (value: string) => page.waitForFunction(
        wanted => (document.querySelector("#caretOverlay") as HTMLTextAreaElement).value === wanted, value);
      await overlay(page).focus();
      await at(page, 0, "Start");
      // Down goes line by line: into the table, through it and out of it again.
      await key(page, "ArrowDown");
      await holds(`${word} Shed`);
      await cell("1,0,0");
      const box = await caretBox(page);
      await key(page, "ArrowDown");
      await cell("1,1,0");
      await key(page, "ArrowDown");
      await at(page, 2, "After");
      assert.equal(await overlay(page).getAttribute("data-cell"), null);

      // A press in a cell is in that cell, not in the line above the table.
      await press(page, box.x, box.y + box.height / 2);
      await cell("1,0,0");
      await key(page, "End");
      await page.keyboard.type("s!");
      await holds(`${word} Sheds!`);
      const label = (await overlay(page).getAttribute("aria-label"))!;
      assert.match(label, /1/);
      assert.doesNotMatch(label, /[{}]/);

      // Tab, with what is typed right after it; the last cell gets another row.
      await page.keyboard.press("Tab");
      await page.keyboard.type("b");
      await cell("1,0,1");
      await page.locator("#caretOverlay:focus").waitFor();
      await key(page, "Tab");
      await cell("1,1,0");
      await key(page, "Shift+Tab");
      await cell("1,0,1");
      await key(page, "Tab");
      await key(page, "Tab");
      await cell("1,1,1");
      await page.keyboard.press("Tab");
      await page.keyboard.type("new");
      await cell("1,2,0");
      await holds("new");
      await still(page);
      const xml = documentXml((await save(page)).bytes);
      assert.equal((xml.match(/<w:tr[ >]/g) ?? []).length, 3);
      for (const text of [`${word} Sheds!`, "new", "C1", "D1", "After"]) {
        assert.ok(textOf(xml).includes(text), text);
      }
      // Paragraphs of cells are read too, each in its place, the new row before what
      // follows the table. Tab goes to the start of a cell, so the "b" is before "B1".
      assert.deepEqual(await paragraphs(page),
        ["Start", `${word} Sheds!`, "bB1", "C1", "D1", "new", "", "After"]);
    });

    test(`${name} ${lang} Escape and F6 go from the text to the toolbar and back`, async t => {
      const list = '<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>';
      const item = rtl
        ? paragraph(word, true).replace("<w:pPr>", `<w:pPr>${list}`)
        : paragraph(word).replace("<w:p>", `<w:p><w:pPr>${list}</w:pPr>`);
      const { page } = await start(t, engine, paragraph(word, rtl) + item + table([[[word, rtl], ["B1", false]]]) + paragraph(word, rtl), lang);
      assert.equal(await page.locator("#" + await overlay(page).getAttribute("aria-describedby")).textContent(),
        locales[lang].richLeave);
      const where = () => overlay(page).evaluate((el: HTMLTextAreaElement) =>
        [el.dataset.block, el.dataset.cell, el.selectionStart, el.selectionEnd]);
      await overlay(page).focus();
      await at(page, 0, word);
      // In a paragraph, a list item and a cell. In the last two Tab belongs to the text.
      for (const [what, place] of [["a paragraph", '[data-block="0"]'], ["a list", '[data-block="1"]'], ["a cell", "[data-cell]"]]) {
        if (what !== "a paragraph") await key(page, "ArrowDown");
        await page.locator(`#caretOverlay${place}[aria-busy="false"]`).waitFor();
        await key(page, "End");
        const before = await where();
        for (const [away, back] of [["Escape", "Escape"], ["F6", "Shift+F6"], ["Shift+F6", "F6"]]) {
          await page.keyboard.press(away);
          await page.locator("#richToolbar:focus").waitFor();
          await page.keyboard.press(back);
          await page.locator("#caretOverlay:focus").waitFor();
          assert.deepEqual(await where(), before, `${what}: ${away}`);
        }
      }
      // What is typed there does nothing, and the arrow keys go on to the buttons.
      await page.keyboard.press("Escape");
      await page.locator("#richToolbar:focus").waitFor();
      for (const pressed of ["Space", "Enter", "x"]) await page.keyboard.press(pressed);
      await still(page);
      assert.equal(await page.locator("#richBold").getAttribute("aria-pressed"), "false");
      await page.keyboard.press("ArrowDown");
      await page.locator("#richBold:focus").waitFor();
      await page.keyboard.press("Escape");
      await page.locator("#caretOverlay:focus").waitFor();
      assert.equal(await rev(page), 0, "nothing was changed");
      // Escape is the input method's while it composes.
      await key(page, "Control+Home");
      await at(page, 0, word);
      await drive(page, [{ kind: "start" }, { kind: "input", value: other[lang] + word, composing: true }]);
      await page.keyboard.press("Escape");
      assert.equal(await page.locator("#caretOverlay:focus").count(), 1);
      await drive(page, [{ kind: "end" }]);
      await nodeIs(page, 0, other[lang] + word);
    });

    test(`${name} ${lang} deleting a word leaves the text box that stands in it`, async t => {
      const shape = '<w:pict><v:shape xmlns:v="urn:schemas-microsoft-com:vml" style="width:100pt;height:50pt">' +
        "<v:textbox><w:txbxContent><w:p><w:r><w:t>In the box</w:t></w:r></w:p></w:txbxContent></v:textbox>" +
        "</v:shape></w:pict>";
      const run = (text: string) => `<w:r><w:t xml:space="preserve">${text}</w:t></w:r>`;
      const bidi = rtl ? "<w:pPr><w:bidi/></w:pPr>" : "";
      const text = `${word}  ${other[lang]}`;
      const { page } = await start(t, engine,
        `<w:p>${bidi}${run(word + " ")}<w:r>${shape}</w:r>${run(" " + other[lang])}</w:p>`, lang);
      await overlay(page).focus();
      await at(page, 0, text);
      await select(page, word.length + 2);
      await still(page);
      await key(page, "Control+Backspace");
      await nodeIs(page, 0, other[lang]);
      await still(page);
      const xml = documentXml((await save(page)).bytes);
      assert.ok(xml.includes(shape), xml);
      assert.ok(!xml.includes(word), xml);
      await key(page, "Control+z");
      await nodeIs(page, 0, text);
      await still(page);

      // Keyboards of phones may tell of no deletion, only of a word composed anew.
      await at(page, 0, text);
      await select(page, word.length + 2);
      await still(page);
      await drive(page, [
        { kind: "start" },
        { kind: "input", value: other[lang], composing: true, inputType: "insertCompositionText" },
        { kind: "end" },
      ]);
      await nodeIs(page, 0, other[lang]);
      await still(page);
      const composed = documentXml((await save(page)).bytes);
      assert.ok(composed.includes(shape), composed);
      assert.ok(!composed.includes(word), composed);
    });

    test(`${name} ${lang} Tab over several list items moves all of them, and they stay selected`, async t => {
      const list = '<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>';
      const item = (text: string) => rtl
        ? paragraph(text, true).replace("<w:pPr>", `<w:pPr>${list}`)
        : paragraph(text).replace("<w:p>", `<w:p><w:pPr>${list}</w:pPr>`);
      const texts = [1, 2, 3, 4].map(index => `${word} ${index}`);
      const { page } = await start(t, engine, texts.map(item).join(""), lang);
      // The numbers are the engine's: the last item counts on from the ones of its level.
      const last = async () => (await paragraphs(page))[3].replace(texts[3], "").trim();
      const marks = () => page.locator("#docSelection").getAttribute("d");
      assert.equal(await last(), "4.");
      await overlay(page).focus();
      await at(page, 0, texts[0]);
      await key(page, "Shift+ArrowDown");
      await key(page, "Shift+ArrowDown");
      await key(page, "Shift+End");
      await at(page, 2, texts[2]);
      await still(page);
      const selected = await marks();
      assert.ok(selected);
      for (const [press, wanted] of [
        ["Tab", "1."], ["Shift+Tab", "4."], ["Control+z", "1."], ["Control+z", "4."], ["Control+y", "1."],
      ]) {
        const count = await rev(page);
        await page.keyboard.press(press);
        await revIs(page, count + 1);
        await at(page, 2, texts[2]);
        await still(page);
        assert.equal(await last(), wanted, press);
        assert.ok(await marks(), `${press}: it is still selected`);
        assert.ok(await page.locator("#caretOverlay:focus").count(), `${press}: the keyboard stays`);
        if (wanted === "4.") assert.equal(await marks(), selected, press);
      }
      const saved = documentXml((await save(page)).bytes);
      assert.equal(saved.match(/<w:ilvl w:val="1"\/>/g)?.length, 3);
      assert.equal(saved.match(/<w:ilvl w:val="0"\/>/g)?.length, 1);
    });

    test(`${name} ${lang} a document that starts with a table is reached by keyboard too`, async t => {
      const { page } = await start(t, engine, table([[["A1", false], ["B1", false]]]) + paragraph(word, rtl), lang);
      await overlay(page).focus();
      await at(page, 1, word);
      await page.keyboard.type("x");
      await nodeIs(page, 1, "x" + word);
    });

    test(`${name} ${lang} keys go by lines, words, pages and to the ends`, async t => {
      const filler = Array.from({ length: 70 }, (_, index) => paragraph(`${word} ${index}`, rtl)).join("");
      const text = `${word} ABC ${word}`;
      const { page } = await start(t, engine, paragraph(text, rtl) + filler, lang);
      await overlay(page).focus();
      await at(page, 0, text);
      // Left and right are sides of the page, also where the direction changes.
      for (const [arrow, side] of [["ArrowLeft", -1], ["ArrowRight", 1]] as const) {
        // From the side of the page it leaves.
        await key(page, (arrow === "ArrowLeft") === rtl ? "Home" : "End");
        let last = (await caretBox(page)).x;
        for (let step = 0; step < text.length - 1; step++) {
          await key(page, arrow);
          if (await block(page) !== 0) break;
          const next = (await caretBox(page)).x;
          assert.ok((next - last) * side >= -0.5, `${arrow}: ${last} then ${next}`);
          last = next;
        }
        await key(page, "Control+Home");
      }
      await key(page, "Control+End");
      await at(page, 70, `${word} 69`);
      assert.ok(Number(await page.locator("#enginePanel").getAttribute("data-engine-scroll")) > 0, "it is in view");
      await key(page, "Control+Home");
      await at(page, 0, text);
      assert.deepEqual(await selection(page), [0, 0]);
      await key(page, rtl ? "Control+ArrowLeft" : "Control+ArrowRight");
      const [afterWord] = await selection(page);
      assert.ok(afterWord >= word.length && afterWord <= word.length + 1);
      await key(page, "Control+Backspace");
      await nodeIs(page, 0, text.slice(afterWord));
      await still(page);
      await key(page, "Control+z");
      await nodeIs(page, 0, text);
      await still(page);
      await key(page, "PageDown");
      const down = await block(page);
      assert.ok(down > 10, String(down));
      await key(page, "PageUp");
      assert.ok(await block(page) < 3);

      // Delete at the end takes the next paragraph in, Backspace at its start gives up
      // the break the other way.
      await key(page, "Control+Home");
      await key(page, "End");
      await key(page, "Delete");
      await nodeIs(page, 0, text + `${word} 0`);
      await still(page);
      assert.deepEqual(await selection(page), [text.length, text.length]);
      await key(page, "Enter");
      await at(page, 1, `${word} 0`);
      await key(page, "Backspace");
      await at(page, 0, text + `${word} 0`);
    });
  }

  test(`${name} typing fast loses, doubles and reorders nothing`, async t => {
    const { page } = await start(t, engine, twoPages());
    await overlay(page).focus();
    await at(page, 0);
    // The caret moves and text follows, without waiting for either.
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Home");
    const typed = "The quick brown fox jumps over the lazy dog 0123456789. ";
    await page.keyboard.type(typed.repeat(3));
    await page.keyboard.press("Enter");
    await page.keyboard.type("Next");
    await page.keyboard.press("ArrowLeft");
    await page.keyboard.press("ArrowLeft");
    await page.keyboard.type("--");
    await still(page);
    const texts = await paragraphs(page);
    assert.equal(texts[1], typed.repeat(3));
    assert.ok(texts[2].startsWith("Ne--xt"), texts[2].slice(0, 20));

    // Saving right after a key has that key in the file.
    await key(page, "Control+End");
    await page.keyboard.type("The very end");
    const [download] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    assert.equal(await download.failure(), null);
    const saved = documentXml(readFileSync(await download.path()));
    assert.ok(textOf(saved).includes("The very end"));
  });

  test(`${name} a selection that is dragged past the edge scrolls the page`, async t => {
    const { page, canvas } = await start(t, engine, twoPages());
    const scroll = async () => Number(await page.locator("#enginePanel").getAttribute("data-engine-scroll"));
    const count = (await paragraphs(page)).length;
    await page.mouse.move(canvas.x + 200, canvas.y + 300);
    await page.mouse.down();
    await page.mouse.move(canvas.x + 200, canvas.y + canvas.height - 40);
    await page.mouse.move(canvas.x + 200, canvas.y + canvas.height + 15);
    await page.waitForFunction(() =>
      Number(document.querySelector("#enginePanel")!.getAttribute("data-engine-scroll")) > 150);
    await page.mouse.up();
    await still(page);
    const there = await scroll();
    await page.waitForTimeout(300);
    assert.equal(await scroll(), there, "it stops with the button");
    await key(page, "Delete");
    await still(page);
    assert.ok((await paragraphs(page)).length < count - 20);
    await key(page, "Control+z");
    await still(page);
    assert.equal((await paragraphs(page)).length, count);
  });

  test(`${name} text from a menu, a voice or a dictionary goes where the caret is`, async t => {
    const { page, canvas } = await start(t, engine, paragraph("One two") + paragraph("Three"));
    await overlay(page).focus();
    await at(page, 0, "One two");
    // A word replaced in place, as a spelling menu and dictation do it.
    await select(page, 0, 3);
    await drive(page, [{ kind: "input", value: "Won two", inputType: "insertReplacementText" }]);
    await nodeIs(page, 0, "Won two");
    await at(page, 0, "Won two");
    // Over a selection the text box does not hold, the browser only says what it wants.
    await key(page, "Control+a");
    await still(page);
    const prevented = await overlay(page).evaluate(el => !el.dispatchEvent(new InputEvent("beforeinput", {
      inputType: "insertText", data: "Spoken words", bubbles: true, cancelable: true,
    })));
    assert.equal(prevented, true);
    await nodeIs(page, 0, "Spoken words");
    await still(page);
    assert.deepEqual(await paragraphs(page), ["Spoken words"]);
    // An on-screen keyboard has no Enter or Backspace key to press.
    const does = (inputType: string) => overlay(page).evaluate((el, kind) => el.dispatchEvent(
      new InputEvent("beforeinput", { inputType: kind, bubbles: true, cancelable: true })), inputType);
    await does("insertParagraph");
    await at(page, 1, "");
    await does("deleteContentBackward");
    await at(page, 0, "Spoken words");
    await press(page, canvas.x + canvas.width / 2, canvas.y + canvas.height - 30);
    await selectEnd(page);
    await page.keyboard.type("!");
    await nodeIs(page, 0, "Spoken words!");
  });
}
