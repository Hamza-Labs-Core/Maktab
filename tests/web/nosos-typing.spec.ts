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
import { test, type TestContext } from "node:test";
import { type BrowserType, chromium, firefox, type Page, webkit } from "playwright";
import {
  at, caretBox, closeDocument, documentXml, docx, drive, fingers, fontPack, locales, nodeIs, open, openFile, overlay, paragraph, paragraphs, picture, rev, revIs,
  rich, save, select, selectEnd, selection, serve, setLang, slowWorker, still, table, textOf, twoPages,
} from "./nosos-kit.ts";
import { holdWorker } from "./scene-kit.ts";

const words = { en: "River", ar: "كتاب" };
const other = { en: "word", ar: "كلمة" };
type Lang = keyof typeof words;

/** Enough words for several lines. */
const long = (word: string) => Array(60).fill(word).join(" ");

/** Type letters one by one, and print how long each step takes from the key on. Gives the times
 * until the page is drawn, the shortest first. */
async function latency(page: Page, name: string, kind: string, letters: number) {
  await page.evaluate(() => {
    const panel = document.querySelector("#enginePanel")!;
    type Step = "sent" | "edited" | "asked" | "placed" | "arrived" | "shown";
    const state = { down: 0, times: [] as number[], steps: {} as Partial<Record<Step, number[]>> };
    (window as unknown as { latency: typeof state }).latency = state;
    // Where the time goes, from the messages to the engine and back: the byte behind
    // their envelope says what they are (frame.rs). Only the first of each counts.
    // The time of the key is kept apart: `down` is over once the page is drawn.
    let seen = new Set<Step>();
    let pressed = 0;
    const step = (name: Step, when: number) => {
      if (!pressed || seen.has(name)) return;
      seen.add(name);
      (state.steps[name] ??= []).push(when - pressed);
    };
    const kind = (message: { header: ArrayBuffer }) => new Uint8Array(message.header)[34];
    const heard = new WeakSet<Worker>();
    const post = Worker.prototype.postMessage as (...args: unknown[]) => void;
    Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
      if (!heard.has(this)) {
        heard.add(this);
        // After the page's own listener, so the picture is on the page by then.
        this.addEventListener("message", ev => {
          const name = ({ 5: "edited", 15: "placed", 6: "arrived" } as const)[kind(ev.data)];
          if (name) step(name, ev.timeStamp);
          if (name === "arrived") step("shown", performance.now());
        });
      }
      const name = ({ 5: "sent", 6: "asked" } as const)[kind(args[0] as { header: ArrayBuffer })];
      if (name) step(name, performance.now());
      return post.apply(this, args);
    } as typeof Worker.prototype.postMessage;
    // The number of pages drawn so far. It is written again whenever anything about the
    // engine changes, also when the letter is only sent: only a higher one is a page.
    const drawn = () => Number(panel.getAttribute("data-engine-frames"));
    let before = drawn();
    document.addEventListener("keydown", () => {
      state.down = pressed = performance.now();
      seen = new Set();
      before = drawn();
    }, true);
    new MutationObserver(() => {
      if (!state.down || drawn() <= before) return;
      state.times.push(performance.now() - state.down);
      state.down = 0;
    }).observe(panel, { attributes: true, attributeFilter: ["data-engine-frames"] });
  });
  for (let index = 0; index < letters; index++) {
    await page.keyboard.press("a");
    await page.waitForFunction(
      wanted => (window as unknown as { latency: { times: number[] } }).latency.times.length > wanted, index);
    await still(page);
  }
  const times: number[] = await page.evaluate(() =>
    (window as unknown as { latency: { times: number[] } }).latency.times.slice().sort((a, b) => a - b));
  // Half of the letters got this far in this time after the key.
  const steps = await page.evaluate(() =>
    Object.entries((window as unknown as { latency: { steps: Record<string, number[]> } }).latency.steps)
      .map(([step, all]) => [step, all.sort((a, b) => a - b)[all.length >> 1]] as const)
      .sort((a, b) => a[1] - b[1]).map(([step, ms]) => `${step} ${ms.toFixed(0)}`).join(", "));
  console.log(`latency ${name} ${kind}: median ${times[letters >> 1].toFixed(0)} ms, slowest ${times[letters - 1].toFixed(0)} ms (${steps})`);
  return times;
}

/** Paste a text at the caret. */
function pasteText(page: Page, text: string) {
  return page.evaluate(text => {
    const data = new DataTransfer();
    data.setData("text/plain", text);
    const paste = new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true });
    // Firefox takes no text with an event a page makes.
    if (paste.clipboardData?.getData("text/plain") !== text) {
      Object.defineProperty(paste, "clipboardData", { value: data });
    }
    document.activeElement!.dispatchEvent(paste);
  }, text);
}

async function start(t: TestContext, engine: BrowserType, body: string | Buffer, lang: Lang = "en") {
  const { origin } = await serve(t);
  const browser = await engine.launch();
  t.after(() => browser.close());
  const { page } = await open(browser, origin);
  await setLang(page, lang);
  await openFile(page, "page.docx", typeof body === "string" ? docx(body) : body);
  await rich(page, { rev: "0" });
  await still(page);
  const canvas = (await page.locator("#engineCanvas").boundingBox())!;
  return { page, canvas };
}

/** Press the page and wait until the caret is there. */
async function press(page: Page, x: number, y: number, options: Parameters<Page["mouse"]["click"]>[2] = {}) {
  await page.mouse.click(x, y, options);
  await page.locator('#caretOverlay:focus[aria-busy="false"]').waitFor();
}

async function key(page: Page, name: string) {
  await page.keyboard.press(name);
  await page.locator('#caretOverlay[aria-busy="false"]').waitFor();
}

const block = async (page: Page) => Number(await overlay(page).getAttribute("data-block"));

/** Drag over the page from one point to another. */
async function drag(page: Page, from: [number, number], to: [number, number]) {
  await page.mouse.move(...from);
  await page.mouse.down();
  await page.mouse.move((from[0] + to[0]) / 2, (from[1] + to[1]) / 2);
  await page.mouse.move(...to);
  await page.mouse.up();
  await still(page);
}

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

    test(`${name} ${lang} undo and redo bring the caret to the change`, async t => {
      const filler = Array.from({ length: 60 }, (_, index) => paragraph(`${word} ${index}`, rtl)).join("");
      const { page, canvas } = await start(t, engine, paragraph(word, rtl) + filler, lang);
      await overlay(page).focus();
      await at(page, 0, word);
      await key(page, "End");
      await page.keyboard.type(other[lang]);
      await nodeIs(page, 0, word + other[lang]);
      await still(page);
      const end = word.length + other[lang].length;
      // Far away, on the next page, and typing without waiting for the caret.
      await key(page, "Control+End");
      await at(page, 60, `${word} 59`);
      await page.keyboard.press("Control+z");
      await page.keyboard.type("1");
      await nodeIs(page, 0, word + "1");
      await at(page, 0, word + "1");
      await still(page);
      assert.deepEqual(await selection(page), [word.length + 1, word.length + 1]);
      const caret = await caretBox(page);
      assert.ok(caret.y >= canvas.y && caret.y + caret.height <= canvas.y + canvas.height, "it is in view");
      await key(page, "Control+z");
      await still(page);
      assert.equal((await paragraphs(page))[0], word);

      // Done again: behind what is there again.
      await key(page, "End");
      await page.keyboard.type(other[lang]);
      await nodeIs(page, 0, word + other[lang]);
      await still(page);
      await key(page, "Control+z");
      await nodeIs(page, 0, word);
      await still(page);
      await key(page, "Control+End");
      await at(page, 60);
      await key(page, "Control+y");
      await at(page, 0, word + other[lang]);
      await still(page);
      assert.deepEqual(await selection(page), [end, end]);
      assert.equal((await paragraphs(page))[60], `${word} 59`, "nothing went in where the caret was");
    });

    test(`${name} ${lang} undo selects again what was selected`, async t => {
      const texts = [`${word} 1`, `${word} 2`, `${word} 3`];
      const { page } = await start(t, engine, texts.map(text => paragraph(text, rtl)).join(""), lang);
      const marks = () => page.locator("#docSelection").getAttribute("d");
      await overlay(page).focus();
      await at(page, 0, texts[0]);
      await key(page, "Home");
      await key(page, "Shift+ArrowDown");
      await key(page, "Shift+End");
      await at(page, 1, texts[1]);
      await still(page);
      const selected = await marks();
      assert.ok(selected);
      for (const act of ["Delete", "x", "Control+b"]) {
        const count = await rev(page);
        await page.keyboard.press(act);
        await revIs(page, count + 1);
        await still(page);
        // From somewhere else. Bold is taken back where it is.
        if (act !== "Control+b") {
          await key(page, "Control+End");
          await still(page);
        }
        await key(page, "Control+z");
        await at(page, 1, texts[1]);
        await still(page);
        assert.deepEqual(await paragraphs(page), texts, act);
        assert.equal(await marks(), selected, act);
        assert.equal(await page.locator("#docCaret").isVisible(), false, act);
      }
      // What is typed next goes in its place, in one step.
      await page.keyboard.type("y");
      await nodeIs(page, 0, "y");
      await still(page);
      assert.deepEqual(await paragraphs(page), ["y", texts[2]]);
    });

    test(`${name} ${lang} undo takes back a whole word typed over a selection`, async t => {
      const texts = [`${word} 1`, `${word} 2`, `${word} 3`];
      const { page } = await start(t, engine, texts.map(text => paragraph(text, rtl)).join(""), lang);
      const marks = () => page.locator("#docSelection").getAttribute("d");
      const typed = other[lang];
      const reads = async (wanted: string[], what: string) => {
        await still(page);
        assert.deepEqual(await paragraphs(page), wanted, what);
      };
      await overlay(page).focus();
      await at(page, 0, texts[0]);

      // A pause ends a word. A slow computer makes none here.
      await page.evaluate(() => {
        const now = Date.now();
        Date.now = () => now;
      });

      // The first word of a paragraph, and two paragraphs from their start to their end.
      const picks: [string, () => Promise<void>, string, number, string[]][] = [
        ["a word", () => select(page, 0, word.length), texts[0].slice(word.length), 0, texts.slice(1)],
        ["two paragraphs", async () => {
          await key(page, "Shift+ArrowDown");
          await key(page, "Shift+End");
        }, "", 1, texts.slice(2)],
      ];
      for (const [what, pick, tail, holds, after] of picks) {
        // By a quick engine, and by one that has the first letter while the others are typed.
        for (const delay of [0, 100]) {
          const about = `${what}, ${delay} ms`;
          await key(page, "Control+Home");
          await at(page, 0, texts[0]);
          await pick();
          await page.waitForFunction(() => document.querySelector("#docSelection")?.getAttribute("d"));
          await at(page, holds, texts[holds]);
          await still(page);
          const selected = await marks();
          assert.ok(selected, about);

          await slowWorker(page, delay);
          await page.keyboard.type(typed);
          await slowWorker(page, 0);
          await nodeIs(page, 0, typed + tail);
          await reads([typed + tail, ...after], about);
          await key(page, "Control+z");
          await at(page, holds, texts[holds]);
          await reads(texts, about + ": undone at once");
          assert.equal(await marks(), selected, about + ": selected again");
          await key(page, "Control+y");
          await at(page, 0, typed + tail);
          await reads([typed + tail, ...after], about + ": done again at once");
          assert.deepEqual(await selection(page), [typed.length, typed.length], about);
          await key(page, "Control+z");
          await at(page, holds, texts[holds]);
          await reads(texts, about);

          // A second word is a step of its own.
          await page.keyboard.type(`${typed} ${word}`);
          await nodeIs(page, 0, `${typed} ${word}${tail}`);
          await still(page);
          await key(page, "Control+z");
          await reads([`${typed} ${tail}`, ...after], about + ": the second word");
          await key(page, "Control+z");
          await at(page, holds, texts[holds]);
          await reads(texts, about + ": the first word");
          assert.equal(await marks(), selected, about + ": selected again");
        }
      }

      // Composed over the first word, with a letter typed right behind it.
      await key(page, "Control+Home");
      await at(page, 0, texts[0]);
      await select(page, 0, word.length);
      await page.waitForFunction(() => document.querySelector("#docSelection")?.getAttribute("d"));
      await still(page);
      const selected = await marks();
      const tail = texts[0].slice(word.length);
      await overlay(page).evaluate((el: HTMLTextAreaElement, [composed, value]) => {
        el.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true, data: "" }));
        el.value = value;
        el.setSelectionRange(composed.length, composed.length);
        el.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertCompositionText", isComposing: true }));
        el.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: composed }));
      }, [typed, typed + tail] as const);
      const letter = typed[0];
      await page.keyboard.type(letter);
      await nodeIs(page, 0, typed + letter + tail);
      await still(page);
      await key(page, "Control+z");
      await at(page, 0, texts[0]);
      await reads(texts, "composed: undone at once");
      assert.equal(await marks(), selected, "composed: selected again");
      await key(page, "Control+y");
      await at(page, 0, typed + letter + tail);
      await reads([typed + letter + tail, ...texts.slice(1)], "composed: done again at once");
    });

    test(`${name} ${lang} a press and what is typed before the first page is drawn are done once it is`, async t => {
      const texts = [`${word} 1`, `${word} 2`, `${word} 3`];
      const file = docx(texts.map(text => paragraph(text, rtl)).join(""));
      const { page, canvas } = await start(t, engine, file, lang);
      const typed = other[lang];
      // Where the second line ends.
      await overlay(page).focus();
      await at(page, 0, texts[0]);
      await key(page, "ArrowDown");
      await key(page, "End");
      await at(page, 1, texts[1]);
      await still(page);
      const caret = await caretBox(page);
      const [x, y] = [caret.x + caret.width / 2 - canvas.x, caret.y + caret.height / 2 - canvas.y];
      await closeDocument(page);

      // The engine hears nothing before `release`, so all of this is before the first page.
      let downloads = 0;
      page.on("download", () => downloads++);
      const release = await holdWorker(page);
      await openFile(page, "early.docx", file);
      await page.locator("#caretOverlay:focus").waitFor();
      assert.equal(await page.locator("#enginePanel").getAttribute("data-engine-frames"), "0");
      await page.keyboard.type(typed + " ");
      const now = (await page.locator("#engineCanvas").boundingBox())!;
      await page.mouse.click(now.x + x, now.y + y);
      await page.keyboard.type(" " + typed);
      await page.keyboard.press("Enter");
      await page.keyboard.type(typed);
      await page.keyboard.press("Control+s");
      await page.waitForTimeout(300);
      assert.equal(downloads, 0, "there is no file without what was typed");
      assert.equal(await overlay(page).getAttribute("data-block"), null, "no caret yet");
      const [saved] = await Promise.all([page.waitForEvent("download"), release()]);
      const wanted = [`${typed} ${texts[0]}`, `${texts[1]} ${typed}`, typed, texts[2]];
      await at(page, 2, typed);
      await still(page);
      assert.deepEqual(await paragraphs(page), wanted);
      assert.deepEqual(await selection(page), [typed.length, typed.length]);
      assert.equal(textOf(documentXml(readFileSync(await saved.path()))), wanted.join(""));
      assert.equal(await page.locator("#draftReview").isVisible(), false, "nothing was left out");
      assert.equal(downloads, 1, "one save, one file");
    });

    test(`${name} ${lang} undo takes back a whole word typed over list items`, async t => {
      const list = '<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>';
      const item = (text: string) => rtl
        ? paragraph(text, true).replace("<w:pPr>", `<w:pPr>${list}`)
        : paragraph(text).replace("<w:p>", `<w:p><w:pPr>${list}</w:pPr>`);
      const texts = [1, 2, 3].map(index => `${word} ${index}`);
      const { page } = await start(t, engine, texts.map(item).join(""), lang);
      await page.evaluate(() => {
        const now = Date.now();
        Date.now = () => now;
      });
      const before = await paragraphs(page);
      await overlay(page).focus();
      await at(page, 0, texts[0]);
      await key(page, "Shift+ArrowDown");
      await key(page, "Shift+End");
      await at(page, 1, texts[1]);
      await still(page);
      const marks = () => page.locator("#docSelection").getAttribute("d");
      const selected = await marks();
      assert.ok(selected);
      for (const act of ["typed", "again"]) {
        if (act === "typed") await page.keyboard.type(other[lang]);
        else await page.keyboard.press("Control+y");
        await page.waitForFunction(() => document.querySelectorAll("#engineSemantics > p").length === 2);
        await at(page, 0, other[lang]);
        await still(page);
        await key(page, "Control+z");
        await at(page, 1, texts[1]);
        await still(page);
        assert.deepEqual(await paragraphs(page), before, act);
        assert.equal(await marks(), selected, act);
      }
    });

    test(`${name} ${lang} what is done before the first page is drawn outlives a worker that breaks, and fonts that do not come`, async t => {
      const { origin } = await serve(t);
      const browser = await engine.launch();
      t.after(() => browser.close());
      let { page } = await open(browser, origin);
      await setLang(page, lang);
      const typed = other[lang];
      const file = docx(paragraph(word, rtl) + paragraph(word, rtl));

      // Without its fonts nothing opens. That is said, and Retry still opens it.
      const fonts = (url: URL) => url.pathname === fontPack;
      await page.route(fonts, route => route.fulfill({ status: 503 }));
      const release = await holdWorker(page);
      await openFile(page, "early.docx", file);
      await page.locator("#caretOverlay:focus").waitFor();
      await page.keyboard.type(typed);
      await release();
      await page.locator('#enginePanel[data-engine-status="fonts-unavailable"]').waitFor();
      await page.locator("#draftReview").waitFor({ state: "visible" });
      assert.equal(await page.locator("#draftText").textContent(), typed);
      await page.waitForFunction(
        wanted => document.querySelector("#toast.show")?.textContent?.trim() === wanted, locales[lang].richNotOpened);
      await page.unroute(fonts);
      await page.locator("#engineRetry").click();
      await rich(page, { rev: "0" });
      await overlay(page).focus();
      await at(page, 0, word);
      await page.locator("#draftApply:not([disabled])").click();
      await nodeIs(page, 0, typed + word);
      await page.locator("#draftReview").waitFor({ state: "hidden" });

      // The worker breaks with the first message on its way to it. A text that is pasted, a
      // new line and letters wait for the next one.
      ({ page } = await open(browser, origin));
      await setLang(page, lang);
      await holdWorker(page);
      await page.evaluate(() => {
        const state = window as unknown as { posted: number };
        state.posted = 0;
        const post = Worker.prototype.postMessage as (...args: unknown[]) => void;
        Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
          state.posted += 1;
          post.apply(this, args);
        } as typeof Worker.prototype.postMessage;
      });
      await openFile(page, "early.docx", file);
      await page.locator("#caretOverlay:focus").waitFor();
      await pasteText(page, `${typed} ${typed}`);
      await page.keyboard.press("Enter");
      await page.waitForFunction(() => (window as unknown as { posted: number }).posted > 0);
      assert.ok(await page.evaluate(() => (window as unknown as { __break: () => number }).__break()) > 0);
      await page.keyboard.type(typed);
      await nodeIs(page, 1, typed + word);
      await at(page, 1, typed + word);
      await still(page);
      assert.deepEqual(await paragraphs(page), [`${typed} ${typed}`, typed + word, word]);
      assert.deepEqual(await selection(page), [typed.length, typed.length]);
      assert.equal(await page.locator("#draftReview").isVisible(), false, "nothing was left out");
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

    test(`${name} ${lang} what is done before the first page is drawn is not done to another document`, async t => {
      const file = docx(paragraph(word, rtl) + paragraph(word, rtl));
      const { page } = await start(t, engine, file, lang);
      const typed = other[lang];
      const second = docx(paragraph(typed + " 1", rtl) + paragraph(typed + " 2", rtl));
      const asks = page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"]');
      const untouched = async (what: string) => {
        await nodeIs(page, 0, typed + " 1");
        await rich(page, { rev: "0" });
        // The caret of a document that opens, and not where the other one was pressed.
        await at(page, 0, typed + " 1");
        await still(page);
        assert.deepEqual(await selection(page), [0, 0], what);
        assert.deepEqual(await paragraphs(page), [typed + " 1", typed + " 2"], what);
        assert.equal(await page.locator("#draftReview").isVisible(), false, what);
      };
      const early = async (text: string) => {
        await closeDocument(page);
        const release = await holdWorker(page);
        await openFile(page, "first.docx", file);
        await page.locator("#caretOverlay:focus").waitFor();
        const canvas = (await page.locator("#engineCanvas").boundingBox())!;
        await page.mouse.click(canvas.x + canvas.width / 2, canvas.y + 200);
        await page.keyboard.press("ArrowLeft");
        await page.keyboard.type(text);
        await openFile(page, "second.docx", second);
        return release;
      };

      // A press and an arrow are no work, so nothing is asked.
      let release = await early("");
      await page.waitForFunction(() => document.querySelector("#docFilename")?.textContent?.includes("second"));
      assert.equal(await asks.count(), 0);
      await release();
      await untouched("a press");

      // Letters are. They stay with their document until they are given up.
      release = await early(typed);
      await asks.waitFor();
      await page.locator("#btnStay").click();
      await asks.waitFor({ state: "detached" });
      await openFile(page, "second.docx", second);
      await asks.waitFor();
      await asks.locator(".btn-primary").click();
      await asks.waitFor({ state: "detached" });
      await release();
      await untouched("letters");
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

    test(`${name} ${lang} typing far ahead of a slow engine keeps every key in its order`, async t => {
      const { page } = await start(t, engine, paragraph("", rtl) + paragraph(word, rtl), lang);
      await overlay(page).focus();
      await at(page, 0, "");
      // More keys than the engine takes at once, with letters taken away and paragraphs
      // begun among them. What there has to be is counted along.
      await slowWorker(page, 15);
      const lines = [""];
      const type = async (letters: string) => {
        lines[lines.length - 1] += letters;
        await page.keyboard.type(letters);
      };
      for (let line = 0; line < 4; line++) {
        for (let part = 0; part < 4; part++) {
          await type(`${other[lang]}${line}${part} `);
          await type("xy");
          for (let back = 0; back < 3; back++) {
            lines[lines.length - 1] = lines[lines.length - 1].slice(0, -1);
            await page.keyboard.press("Backspace");
          }
          await type(".");
        }
        if (line < 3) {
          lines.push("");
          await page.keyboard.press("Enter");
        }
      }
      // To the start of the line and on typing there, still without waiting.
      await page.keyboard.press("Home");
      await page.keyboard.type("12-");
      lines[lines.length - 1] = "12-" + lines[lines.length - 1];
      await page.keyboard.press("End");
      await type("!");
      assert.equal(await overlay(page).getAttribute("aria-busy"), "true", "the engine is behind");
      const last = lines.length - 1;
      await page.waitForFunction(
        ([id, wanted]) => document.querySelector(id)?.textContent === wanted ||
          document.querySelector("#caretOverlay")?.getAttribute("aria-busy") === "false",
        ["#engine-node-" + last, lines[last]] as const);
      await still(page);
      await slowWorker(page, 0);
      await still(page);
      assert.deepEqual(await paragraphs(page), [...lines, word]);
      await at(page, last, lines[last]);
      assert.deepEqual(await selection(page), [lines[last].length, lines[last].length]);
      const saved = textOf(documentXml((await save(page)).bytes));
      assert.ok(saved.includes(lines.join("")), saved);
    });

    test(`${name} ${lang} a press in the middle of a word being composed keeps the word`, async t => {
      const { page } = await start(t, engine, paragraph(word, rtl) + paragraph(other[lang], rtl), lang);
      const errors: string[] = [];
      page.on("pageerror", error => errors.push(String(error)));
      await overlay(page).focus();
      await at(page, 0, word);
      await key(page, "ArrowDown");
      await at(page, 1, other[lang]);
      const box = await caretBox(page);
      await key(page, "ArrowUp");
      await key(page, "End");
      await at(page, 0, word);
      await drive(page, [{ kind: "start" }, { kind: "input", value: word + other[lang], composing: true }]);
      // With the mouse itself: only that takes the focus away in the middle of the press.
      await page.mouse.click(box.x, box.y + box.height / 2);
      await nodeIs(page, 0, word + other[lang]);
      await at(page, 1, other[lang]);
      await page.keyboard.type("1");
      await still(page);
      assert.deepEqual(await paragraphs(page), [word + other[lang], "1" + other[lang]]);
      assert.deepEqual(errors, []);
    });

    test(`${name} ${lang} cut, copy and paste wait for their turn behind a slow engine`, async t => {
      const texts = [`${word} 1`, `${word} 2`, `${word} 3`];
      const { page } = await start(t, engine, texts.map(text => paragraph(text, rtl)).join(""), lang);
      await overlay(page).focus();
      await at(page, 0, texts[0]);
      await key(page, "ArrowDown");
      await at(page, 1, texts[1]);
      await key(page, "ArrowDown");
      await key(page, "End");
      await at(page, 2, texts[2]);
      const last = await caretBox(page);
      const told = () => page.locator("#enginePanel").evaluate(el => (el.closest("main") ?? document.body).innerText);
      const finish = async () => {
        await slowWorker(page, 0);
        await still(page);
        return paragraphs(page);
      };

      // Everything is selected and cut before the engine has said what is selected.
      await key(page, "Control+Home");
      await slowWorker(page, 40);
      await page.keyboard.press("Control+Shift+End");
      await page.keyboard.press("Control+x");
      await page.keyboard.type("new ");
      await page.keyboard.press("Control+v");
      assert.deepEqual(await finish(), [`new ${texts[0]}`, texts[1], texts[2]], await told());
      // What was cut is on the clipboard too, for other programs.
      await page.keyboard.press("Control+v");
      await nodeIs(page, 2, texts[2] + texts[0]);
      await still(page);
      assert.deepEqual(await paragraphs(page), [`new ${texts[0]}`, texts[1], texts[2] + texts[0], texts[1], texts[2]]);
      for (let step = 0; step < 4; step++) await key(page, "Control+z");
      await still(page);
      while ((await paragraphs(page))[0] !== texts[0]) {
        await key(page, "Control+z");
        await still(page);
      }
      assert.deepEqual(await paragraphs(page), texts);

      // Copied, and the caret put elsewhere at once: the copy is of what was selected.
      await key(page, "Control+Home");
      await slowWorker(page, 40);
      await page.keyboard.press("Shift+ArrowDown");
      await page.keyboard.press("Shift+End");
      await page.keyboard.press("Control+c");
      await page.mouse.click(last.x, last.y + last.height / 2);
      await page.keyboard.press("Control+v");
      assert.deepEqual(await finish(), [texts[0], texts[1], texts[2] + texts[0], texts[1]], await told());
    });

    test(`${name} ${lang} a cut the clipboard refuses deletes nothing, whatever is pressed next`, async t => {
      const texts = [`${word} 1`, `${word} 2`];
      const { page } = await start(t, engine, texts.map(text => paragraph(text, rtl)).join(""), lang);
      await page.evaluate(() => {
        const refuse = () => Promise.reject(new DOMException("refused", "NotAllowedError"));
        for (const name of ["write", "writeText"]) {
          Object.defineProperty(navigator.clipboard, name, { value: refuse, configurable: true });
        }
      });
      await overlay(page).focus();
      await at(page, 0, texts[0]);
      for (const [then, result] of [
        [() => page.keyboard.type("new"), [texts[0], texts[1] + "new"]],
        [() => page.keyboard.press("Control+v"), texts],
      ] as const) {
        await key(page, "Control+Home");
        await slowWorker(page, 40);
        await page.keyboard.press("Control+Shift+End");
        await page.keyboard.press("Control+x");
        await then();
        await slowWorker(page, 0);
        await still(page);
        assert.deepEqual(await paragraphs(page), result);
        while ((await paragraphs(page))[1] !== texts[1]) {
          await key(page, "Control+z");
          await still(page);
        }
      }
    });

    test(`${name} ${lang} leaving asks first while letters still wait`, async t => {
      const { page } = await start(t, engine, paragraph("", rtl), lang);
      const leaves = () => page.evaluate(() => window.dispatchEvent(new Event("beforeunload", { cancelable: true })));
      await overlay(page).focus();
      await at(page, 0, "");
      assert.equal(await leaves(), true, "nothing was typed yet");
      // More than the engine is given at once: the last letters are only in the page.
      await slowWorker(page, 250);
      const typed = other[lang].repeat(12);
      await page.keyboard.type(typed);
      assert.equal(await rev(page) < typed.length, true, "the engine is behind");
      assert.equal(await leaves(), false, "the browser asks before it closes the page");
      const asks = page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"]');
      await page.locator("#btnCloseDoc").click();
      await asks.waitFor();
      await page.locator("#btnStay").click();
      await asks.waitFor({ state: "detached" });
      await openFile(page, "other.docx", docx(paragraph("Other")));
      await asks.waitFor();
      await page.locator("#btnStay").click();
      await asks.waitFor({ state: "detached" });
      await slowWorker(page, 0);
      await nodeIs(page, 0, typed);
      await still(page);
      assert.deepEqual(await paragraphs(page), [typed]);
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

    test(`${name} ${lang} a text of many pages is pasted whole, as one step`, async t => {
      const { page } = await start(t, engine, paragraph(word, rtl) + paragraph("After", rtl), lang);
      // More than the engine takes at once, twice over: about 300,000 bytes.
      const line = (index: number) => `${index} ${other[lang]} `.repeat(rtl ? 5_000 : 9_000).trim();
      const lines = Array.from({ length: 5 }, (_, index) => line(index + 1));
      assert.ok(Buffer.byteLength(lines.join("\n")) > 2 * 128 * 1024);
      await overlay(page).focus();
      await at(page, 0, word);
      await key(page, "End");
      await pasteText(page, "\n" + lines.join("\n") + "\n" + word);
      // What is typed right behind it goes in after its last letter.
      await page.keyboard.type("x");
      await at(page, 6, word + "x").catch(async error => {
        // Whether the letter is gone, or waits because the worker was started again.
        const state = await page.evaluate(() => {
          const area = document.querySelector("#caretOverlay") as HTMLTextAreaElement;
          return { panel: { ...(document.querySelector("#enginePanel") as HTMLElement).dataset },
            caret: { ...area.dataset }, value: area.value.slice(-40),
            draft: document.querySelector("#draftReview")?.textContent?.slice(0, 80) };
        });
        throw Error(`${error.message}\n${JSON.stringify(state)}`);
      });
      await still(page);
      // Its two buttons are always in the page. What is left out makes it visible.
      assert.equal(await page.locator("#draftReview").isVisible(), false, "nothing was left out");
      const saved = documentXml((await save(page)).bytes);
      assert.equal(textOf(saved), word + lines.join("") + word + "x" + "After");
      await key(page, "Control+z");
      await still(page);
      await key(page, "Control+z");
      await still(page);
      assert.deepEqual(await paragraphs(page), [word, "After"]);
    });

    test(`${name} ${lang} what is typed right after a paste stays at the end of its long paragraph`, async t => {
      const { page } = await start(t, engine, paragraph(word, rtl) + paragraph("After", rtl), lang);
      // Longer than any caret came with before, so x went to the short line above, or nowhere.
      const last = `${other[lang]} `.repeat(rtl ? 2_300 : 4_200).trim();
      assert.ok(Buffer.byteLength(last) > 20_000);
      await overlay(page).focus();
      await at(page, 0, word);
      await key(page, "End");
      await pasteText(page, "\n" + word + "\n" + last);
      await page.keyboard.type("x");
      await at(page, 2, last + "x");
      await still(page);
      assert.equal(await page.locator("#draftReview").isVisible(), false, "nothing was left out");
      assert.equal(textOf(documentXml((await save(page)).bytes)), word + word + last + "x" + "After");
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

  test(`${name} how long a letter takes to be drawn`, async t => {
    const page100 = Array.from({ length: 3000 }, (_, index) => paragraph(`Line ${index} of a long document`)).join("");
    for (const [kind, body] of [["two pages", twoPages()], ["about a hundred pages", docx(page100)]] as const) {
      const { page } = await start(t, engine, body);
      await overlay(page).focus();
      await at(page, 0);
      await still(page);
      const times = await latency(page, name, kind, 20);
      // Measured on the CI computers, median and slowest, two pages and a hundred: Chromium
      // 43/66 and 33/42 ms, Firefox 46/87 and 44/64, WebKit 59/86 and 49/67. The limits are
      // 1.7 times the slowest of them. Two letters may meet a busy computer.
      assert.ok(times[10] <= 100, `${kind}, half of the letters: ${times.map(Math.round).join(", ")}`);
      assert.ok(times[17] <= 150, `${kind}, all but two letters: ${times.map(Math.round).join(", ")}`);
    }
  });

  for (const lang of ["en", "ar"] as const) {
    test(`${name} ${lang} a burst of 300 letters is on the page and saved in a short time`, async t => {
      const { page } = await start(t, engine, twoPages(), lang);
      await overlay(page).focus();
      await at(page, 0);
      await key(page, "Control+End");
      await page.keyboard.press("Enter");
      const burst = `${words[lang]} ${other[lang]} `.repeat(40).slice(0, 299) + "!";
      const before = (await paragraphs(page)).length;
      // When the engine's last picture came to the page.
      await page.evaluate(() => {
        const panel = document.querySelector("#enginePanel")!;
        const count = () => panel.getAttribute("data-engine-frames");
        const state = { frames: count(), at: 0 };
        (window as unknown as { drawn: typeof state }).drawn = state;
        new MutationObserver(() => {
          if (count() === state.frames) return;
          state.frames = count();
          state.at = Date.now();
        }).observe(panel, { attributes: true, attributeFilter: ["data-engine-frames"] });
      });
      await page.keyboard.type(burst);
      const typed = Date.now();
      const save = page.waitForEvent("download").then(file => ({ file, at: Date.now() }));
      await page.keyboard.press("Control+s");
      await page.waitForFunction(
        text => [...document.querySelectorAll("#engineSemantics > p")].at(-1)?.textContent === text, burst);
      const { file, at: done } = await save;
      const saved = done - typed;
      // The text is there for screen readers. Wait for the picture of it too.
      await still(page);
      const last = await page.evaluate(() => (window as unknown as { drawn: { at: number } }).drawn.at);
      assert.notEqual(last, 0, "a picture came since the first letter");
      const shown = last - typed;
      console.log(`burst ${name} ${lang}: on the page ${shown} ms and saved ${saved} ms after the last letter`);
      assert.equal(await file.failure(), null);
      assert.ok(textOf(documentXml(readFileSync(await file.path()))).includes(burst), "every letter, in order");
      assert.ok((await paragraphs(page)).length <= before + 1);
      assert.ok(shown <= 1500, `on the page after ${shown} ms`);
      assert.ok(saved <= 3000, `saved after ${saved} ms`);
      // Undo takes back a word at a time, also of letters that waited.
      await key(page, "Control+z");
      await still(page);
      const left = (await paragraphs(page)).at(-1)!;
      assert.ok(burst.startsWith(left) && left.length < 300 && left.length > 280, left.slice(-20));
    });

    test(`${name} ${lang} letters and undo in a text of 100 KB keep their order and the engine`, async t => {
      const word = words[lang];
      const text = `${word} `.repeat(Math.ceil(100_000 / (Buffer.byteLength(word) + 1))).trim();
      const { page } = await start(t, engine, paragraph(text, lang === "ar") + paragraph("After"), lang);
      await overlay(page).focus();
      await at(page, 0, text);
      // Its last line, from the paragraph after it.
      await key(page, "Control+End");
      await key(page, "ArrowUp");
      await at(page, 0, text);
      await key(page, "End");
      await still(page);
      await latency(page, name, `a paragraph of 100 KB, ${lang}`, 5);
      await at(page, 0, text + "aaaaa");
      // A long text goes in, out and in again. The engine is not started again for it.
      const took: string[] = [];
      const timed = async (what: string, act: () => Promise<unknown>, blocks: number) => {
        const from = Date.now();
        await act();
        await page.waitForFunction(count => document.querySelectorAll('[id^="engine-node-"]').length === count, blocks);
        await page.locator('#caretOverlay[aria-busy="false"]').waitFor();
        took.push(`${what} ${Date.now() - from} ms`);
      };
      await timed("paste", () => pasteText(page, "\n" + [text, text, text].join("\n")), 5);
      await still(page);
      await timed("undo", () => page.keyboard.press("Control+z"), 2);
      await still(page);
      await timed("redo", () => page.keyboard.press("Control+y"), 5);
      console.log(`latency ${name} three paragraphs of 100 KB, ${lang}: ${took.join(", ")}`);
      await still(page);
      assert.equal(await page.locator("#enginePanel").getAttribute("data-engine-generation"), "1");
    });
  }

  test(`${name} a file the engine cannot write is said, and the editor is not stopped for it again`, async t => {
    const { page } = await start(t, engine, paragraph("one"));
    await overlay(page).focus();
    await at(page, 0, "one");
    await page.evaluate(() => {
      const state = window as unknown as { broken: boolean; asked: number };
      Object.assign(state, { broken: true, asked: 0 });
      const post = Worker.prototype.postMessage as (...args: unknown[]) => void;
      Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
        const asked = new Uint8Array((args[0] as { header: ArrayBuffer }).header);
        // An export is 9. The worker stops at it.
        if (asked[34] !== 9 || !state.broken) return post.apply(this, args);
        state.asked++;
        setTimeout(() => this.dispatchEvent(new Event("error", { cancelable: true })));
      } as typeof Worker.prototype.postMessage;
    });
    const asked = () => page.evaluate(() => (window as unknown as { asked: number }).asked);
    await page.keyboard.type("x");
    // It is asked for again once by itself. Then the engine waits for the user.
    await page.locator("#engineRetry").waitFor();
    assert.equal(await asked(), 2);
    await page.locator("#engineRetry").click();
    await page.locator('#enginePanel[data-engine-status="ready"]').waitFor();
    await nodeIs(page, 0, "xone");
    // Longer than the pause after which a file is written by itself.
    await page.waitForTimeout(1_500);
    assert.equal(await asked(), 2, "not asked for again by itself");
    // The button has the focus now.
    await overlay(page).focus();
    await at(page, 0, "xone");
    await key(page, "Home");
    await page.keyboard.type("y");
    await nodeIs(page, 0, "yxone");
    // Whoever saves gets the file as soon as it can be written.
    await page.evaluate(() => { (window as unknown as { broken: boolean }).broken = false; });
    // One press is enough.
    await page.locator("#btnSaveTop:not([disabled])").waitFor();
    const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    assert.equal(textOf(documentXml(readFileSync(await file.path()))), "yxone");
  });

  test(`${name} a finger scrolls the page, a tap types, and the caret stays in a narrow view`, async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const context = await browser.newContext({
      locale: "en-US", viewport: { width: 390, height: 780 }, reducedMotion: "reduce", hasTouch: true,
    });
    const page = await context.newPage();
    await page.goto(origin);
    await page.locator("#btnOpenMain").waitFor();
    // A touch screen beside a mouse. On a phone the page is fitted: see below.
    await fingers(page, false);
    const text = "A line that is wider than the screen of a phone, by a good deal, as most are";
    const rest = Array.from({ length: 70 }, (_, index) => paragraph(`Line ${index}`)).join("");
    await openFile(page, "phone.docx", docx(paragraph(text) + rest));
    await rich(page, { rev: "0" });
    await still(page);
    const canvas = (await page.locator("#engineCanvas").boundingBox())!;
    const scroll = async () => Number(await page.locator("#enginePanel").getAttribute("data-engine-scroll"));
    const finger = (kind: string, y: number) => page.locator("#engineCanvas").dispatchEvent(kind, {
      pointerId: 7, pointerType: "touch", isPrimary: true, clientX: 150, clientY: y, bubbles: true,
    });
    const from = canvas.y + 300;
    await finger("pointerdown", from);
    for (const by of [20, 80, 160]) await finger("pointermove", from - by);
    await finger("pointerup", from - 160);
    await page.waitForFunction(() =>
      document.querySelector("#enginePanel")!.getAttribute("data-engine-scroll") === "160");
    await finger("pointerdown", from - 160);
    await finger("pointermove", from + 40);
    await finger("pointerup", from + 40);
    await page.waitForFunction(() =>
      document.querySelector("#enginePanel")!.getAttribute("data-engine-scroll") === "0");

    // A tap puts the caret in the line, and the end of the line is brought into view.
    // The margin of a file that names none is 72 pixels, and the first line is right under it.
    await page.touchscreen.tap(150, canvas.y + 72 + 8);
    await at(page, 0, text);
    await key(page, "End");
    await still(page);
    const inView = async () => {
      const x = (await caretBox(page)).x;
      return x >= 0 && x <= 390;
    };
    assert.ok(await inView(), "the end of the line is in view");
    await page.keyboard.type("!");
    await nodeIs(page, 0, text + "!");
    await key(page, "Home");
    await still(page);
    assert.ok(await inView(), "the start of the line is in view");
    assert.equal(await scroll(), 0);
  });

  test(`${name} a finger that rests on a phone selects the word before there is a caret`, async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page } = await open(browser, origin);
    await fingers(page);
    const text = "Many words stand in this line so that a finger is always on one of them here";
    await openFile(page, "phone.docx", docx(paragraph(text) + paragraph("Last")));
    await rich(page, { rev: "0" });
    assert.equal(await page.locator("#caretOverlay:focus").count(), 0, "it waits for a finger");
    const canvas = (await page.locator("#engineCanvas").boundingBox())!;
    // On the first line. Under the last one every press is at the end of the text.
    const x = canvas.x + canvas.width / 2 - 100;
    const y = canvas.y + 72 + 8;
    const finger = (kind: string) => page.locator("#engineCanvas").dispatchEvent(kind, {
      pointerId: 7, pointerType: "touch", isPrimary: true, bubbles: true, clientX: x, clientY: y,
    });
    /** The word the finger rests on, once it is selected. */
    const chosen = async (line: string) => {
      await page.waitForFunction(() => {
        const el = document.querySelector("#caretOverlay") as HTMLTextAreaElement;
        return el.selectionStart < el.selectionEnd;
      });
      await at(page, 0, line);
      await still(page);
      const [start, end] = await selection(page);
      assert.match(line.slice(start, end), /^\w+ ?$/, `one word is selected: ${start} to ${end}`);
      return [start, end];
    };
    await finger("pointerdown");
    const [start, end] = await chosen(text);
    await finger("pointerup");
    await page.locator("#caretOverlay:focus").waitFor();
    await still(page);
    assert.deepEqual(await selection(page), [start, end], "the word stays selected");
    // Some browsers tell of a press of the mouse once the finger is up. It is no second press.
    for (const kind of ["mousedown", "mouseup"]) {
      await page.locator("#engineCanvas").dispatchEvent(kind, {
        bubbles: true, button: 0, detail: 1, clientX: x, clientY: y,
      });
    }
    await still(page);
    assert.deepEqual(await selection(page), [start, end], "the word is still selected");
    await page.keyboard.type("y");
    const typed = text.slice(0, start) + "y" + text.slice(end);
    await nodeIs(page, 0, typed);
    await still(page);
    assert.equal((await paragraphs(page))[1], "Last");

    // A real press right after the finger went up counts, with no made-up one in between.
    await finger("pointerdown");
    const [from, to] = await chosen(typed);
    await finger("pointerup");
    await page.mouse.click(x - 150, y);
    await still(page);
    const caret = await selection(page);
    assert.ok(caret[0] === caret[1] && caret[0] > 0 && caret[0] < from,
      `the caret went to the press: it is at ${caret}, and the word was at ${from} to ${to}`);
  });

  test(`${name} another document stops a page that glides on and a finger that rests`, async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const context = await browser.newContext({ locale: "en-US", reducedMotion: "no-preference" });
    const page = await context.newPage();
    await page.goto(origin);
    await page.locator("#btnOpenMain").waitFor();
    await fingers(page);
    const openLines = async (word: string) => {
      const lines = Array.from({ length: 200 }, (_, index) => paragraph(`${word} ${index}`)).join("");
      await openFile(page, word + ".docx", docx(lines));
      await nodeIs(page, 0, word + " 0");
      await rich(page, { rev: "0" });
      await still(page);
    };
    // The next step of the glide, or the end of the rest, is kept back and comes once the
    // other document is there. So it does not matter how long opening it takes.
    const act = (glides: boolean) => page.locator("#engineCanvas").evaluate((canvas, glides) => {
      const { left, top } = canvas.getBoundingClientRect();
      const finger = (kind: string, y: number) => canvas.dispatchEvent(new PointerEvent(kind, {
        pointerId: 7, pointerType: "touch", isPrimary: true, bubbles: true, clientX: left + canvas.clientWidth / 2 - 250, clientY: top + y,
      }));
      const kept: (() => void)[] = [];
      const { requestAnimationFrame, setTimeout } = window;
      const keep = (last: () => void) => {
        window.requestAnimationFrame = step => kept.push(() => step(performance.now()));
        window.setTimeout = ((step: () => void) => kept.push(step)) as unknown as typeof window.setTimeout;
        last();
        window.requestAnimationFrame = requestAnimationFrame;
        window.setTimeout = setTimeout;
      };
      if (glides) {
        finger("pointerdown", 300);
        finger("pointermove", 260);
        finger("pointermove", 200);
        keep(() => finger("pointerup", 200));
      } else {
        keep(() => finger("pointerdown", 80));
      }
      (window as unknown as { kept: typeof kept }).kept = kept;
      return kept.length;
    }, glides);
    const goOn = () => page.evaluate(() => {
      for (const step of (window as unknown as { kept: (() => void)[] }).kept) step();
    });
    const untouched = async (what: string) => {
      await page.waitForTimeout(200);
      await still(page);
      assert.equal(await page.locator("#enginePanel").getAttribute("data-engine-scroll"), "0", what);
      assert.equal(await overlay(page).getAttribute("data-block"), null, what + ": no caret");
    };

    await openLines("One");
    assert.ok(await act(true) > 0, "the page glides on");
    await openLines("Two");
    await goOn();
    await untouched("a glide, and another document opened");
    assert.ok(await act(false) > 0, "the finger rests");
    await closeDocument(page);
    await openLines("Three");
    await goOn();
    await untouched("a rest, and the document closed");
    // The same with no other document in between does something, so the test can fail.
    assert.ok(await act(false) > 0);
    await goOn();
    await at(page, 0, "Three 0");
  });

  test(`${name} on a phone another document does not keep the keyboard of the one before`, async t => {
    const { page, canvas } = await start(t, engine, paragraph("First"));
    await fingers(page);
    await page.mouse.click(canvas.x + 120, canvas.y + 80);
    await page.locator('#caretOverlay:focus[data-block="0"]').waitFor();
    await openFile(page, "second.docx", docx(paragraph("Second") + paragraph("Last")));
    await nodeIs(page, 0, "Second");
    await rich(page, { rev: "0" });
    await still(page);
    assert.equal(await page.locator("#caretOverlay:focus").count(), 0, "no keys without a tap");
    assert.equal(await overlay(page).getAttribute("data-block"), null, "no caret");
    assert.equal(await page.locator("#enginePanel").getAttribute("data-engine-scroll"), "0");
    // A tap brings both.
    await page.mouse.click(canvas.x + 120, canvas.y + 80);
    await page.locator('#caretOverlay:focus[data-block="0"]').waitFor();
    await page.keyboard.type("x");
    await page.waitForFunction(() => document.querySelector("#engine-node-0")?.textContent?.length === 7);
  });

  test(`${name} on a phone saving, staying and leaving bring no keys without a tap`, async t => {
    const { page, canvas } = await start(t, engine, paragraph("First"));
    await closeDocument(page);
    await fingers(page);
    const opened = async (word: string) => {
      await openFile(page, word + ".docx", docx(paragraph(word)));
      await nodeIs(page, 0, word);
      await rich(page, { rev: "0" });
      await still(page);
    };
    const untouched = async (what: string) => {
      // Longer than it takes to give the keyboard back.
      await page.waitForTimeout(200);
      assert.equal(await page.locator("#caretOverlay:focus").count(), 0, what);
      assert.equal(await overlay(page).getAttribute("data-block"), null, what + ": no caret");
    };
    await opened("First");
    await untouched("opened");
    await save(page);
    await untouched("saved");
    // After a tap the keyboard stays with the text.
    await press(page, canvas.x + 120, canvas.y + 80);
    await page.keyboard.press("End");
    await page.keyboard.type(" and more");
    await nodeIs(page, 0, "First and more");
    await save(page);
    assert.equal(await page.locator("#caretOverlay:focus").count(), 1);
    const asks = page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"]');
    await openFile(page, "second.docx", docx(paragraph("Second")));
    await asks.waitFor();
    await page.locator("#btnStay").click();
    await asks.waitFor({ state: "detached" });
    await still(page);
    assert.deepEqual(await paragraphs(page), ["First and more"]);
    await openFile(page, "second.docx", docx(paragraph("Second")));
    await asks.waitFor();
    await asks.locator(".btn-primary").click();
    await asks.waitFor({ state: "detached" });
    await nodeIs(page, 0, "Second");
    await rich(page, { rev: "0" });
    await still(page);
    await untouched("left for another document");
  });

  test(`${name} the caret stays above the keys of a phone`, async t => {
    const lines = Array.from({ length: 60 }, (_, index) => paragraph(`Line ${index}`)).join("");
    const { page, canvas } = await start(t, engine, lines);
    // The keys lie over the page, which stays as large as it was: only this tells of them.
    const keys = (seen: number | null, zoom = 1) => page.evaluate(([height, zoom]) => {
      const view = window.visualViewport!;
      for (const [name, value] of [["height", height && height / zoom], ["scale", zoom]] as const) {
        if (height === null) delete (view as unknown as Record<string, unknown>)[name];
        else Object.defineProperty(view, name, { configurable: true, get: () => value });
      }
      for (const kind of ["resize", "scroll"]) view.dispatchEvent(new Event(kind));
    }, [seen, zoom] as const);
    const scroll = async () => Number(await page.locator("#enginePanel").getAttribute("data-engine-scroll"));
    const seen = canvas.y + 200;
    const above = async (what: string) => {
      await page.waitForFunction(end => {
        const box = document.querySelector("#docCaret")!.getBoundingClientRect();
        return box.height > 0 && box.bottom <= end;
      }, seen).catch(() => assert.fail(`${what}: the caret is behind the keys`));
      await still(page);
      const box = await caretBox(page);
      assert.ok(box.y >= canvas.y && box.y + box.height <= seen, `${what}: ${JSON.stringify(box)}`);
    };
    await press(page, canvas.x + 150, canvas.y + 420);
    assert.ok((await caretBox(page)).y > seen, "the line is where the keys come");
    assert.equal(await scroll(), 0);
    // The browser zooms: half of the window is seen, and the text stays where it is.
    const whole = await page.evaluate(() => innerHeight);
    await keys(whole, 2);
    await page.waitForTimeout(200);
    assert.equal(await scroll(), 0, "zoomed");
    // With the keys the caret comes into view, also while zoomed.
    await keys(seen, 2);
    await page.waitForFunction(() =>
      Number(document.querySelector("#enginePanel")!.getAttribute("data-engine-scroll")) > 0);
    await keys(whole);
    await page.mouse.wheel(0, -5000);
    await page.locator('#enginePanel[data-engine-scroll="0"]').waitFor();
    await still(page);
    await press(page, canvas.x + 190, canvas.y + 420);
    await keys(seen);
    await above("the keys came");
    for (let index = 0; index < 12; index++) await page.keyboard.press("Enter");
    await page.keyboard.type("typed");
    await above("typing");

    // Who scrolls away to read stays there, also when the keys change their height.
    await page.mouse.move(canvas.x + 150, canvas.y + 100);
    await page.mouse.wheel(0, 300);
    await still(page);
    const read = await scroll();
    await keys(seen - 20);
    await page.waitForTimeout(200);
    assert.equal(await scroll(), read);
    // The next letter brings it back.
    await keys(seen);
    await page.keyboard.type("x");
    await above("typing again");
    await keys(null);
  });

  test(`${name} a finger that rests while a word is composed ends the word and selects`, async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page } = await open(browser, origin);
    const text = "Many words stand in this line so that a finger is always on one of them here";
    await openFile(page, "composed.docx", docx(paragraph("First") + paragraph(text)));
    await rich(page, { rev: "0" });
    await overlay(page).focus();
    await at(page, 0, "First");
    await selectEnd(page);
    await still(page);
    await drive(page, [{ kind: "start" }, { kind: "input", value: "First word", composing: true }]);
    const canvas = (await page.locator("#engineCanvas").boundingBox())!;
    const finger = (kind: string) => page.locator("#engineCanvas").dispatchEvent(kind, {
      pointerId: 7, pointerType: "touch", isPrimary: true, bubbles: true,
      clientX: canvas.x + canvas.width / 2, clientY: canvas.y + 200,
    });
    await finger("pointerdown");
    await at(page, 1, text);
    assert.ok(await page.locator("#caretOverlay:focus").count(), "the keys stay up");
    await finger("pointerup");
    await still(page);
    assert.deepEqual(await paragraphs(page), ["First word", text], "the word is there once");
    const [start, end] = await selection(page);
    assert.match(text.slice(start, end), /^\w+ ?$/, "one word is selected");
  });

  test(`${name} a key stops a page that glides on after a finger`, async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const context = await browser.newContext({ locale: "en-US", reducedMotion: "no-preference" });
    const page = await context.newPage();
    await page.goto(origin);
    await page.locator("#btnOpenMain").waitFor();
    const lines = Array.from({ length: 300 }, (_, index) => paragraph(`Line ${index}`)).join("");
    await openFile(page, "long.docx", docx(lines));
    await rich(page, { rev: "0" });
    await overlay(page).focus();
    await at(page, 0, "Line 0");
    await still(page);
    // In one go, so that it is a quick finger on a slow computer too.
    await page.locator("#engineCanvas").evaluate(canvas => {
      const { left, top } = canvas.getBoundingClientRect();
      for (const [kind, y] of [["pointerdown", 300], ["pointermove", 260], ["pointermove", 200], ["pointerup", 200]] as const) {
        canvas.dispatchEvent(new PointerEvent(kind, {
          pointerId: 7, pointerType: "touch", isPrimary: true, bubbles: true, clientX: left + 150, clientY: top + y,
        }));
      }
    });
    await page.waitForFunction(() =>
      Number(document.querySelector("#enginePanel")!.getAttribute("data-engine-scroll")) > 150);
    await page.keyboard.press("ArrowRight");
    await still(page);
    const canvas = (await page.locator("#engineCanvas").boundingBox())!;
    const { y } = await caretBox(page);
    assert.ok(y >= canvas.y && y < canvas.y + canvas.height, "the caret is in view, and the page stays there");
  });

  // Only here can a test put real fingers on the screen, so that the browser's own panning
  // takes part.
  if (engine === chromium) {
    test(`${name} a finger that rested selects across, and one that did not pans the page`, async t => {
      const { origin } = await serve(t);
      const browser = await engine.launch();
      t.after(() => browser.close());
      const context = await browser.newContext({
        locale: "en-US", viewport: { width: 390, height: 780 }, reducedMotion: "reduce", hasTouch: true,
      });
      const page = await context.newPage();
      await page.goto(origin);
      await page.locator("#btnOpenMain").waitFor();
      // A touch screen beside a mouse. On a phone the page is fitted: see below.
      await fingers(page, false);
      const text = "A line that is wider than the screen of a phone, by a good deal, as most are";
      await openFile(page, "phone.docx", docx(paragraph(text) + paragraph("Last")));
      await rich(page, { rev: "0" });
      await still(page);
      const canvas = (await page.locator("#engineCanvas").boundingBox())!;
      const across = () => page.locator("#pdfViewport").evaluate(el => el.scrollLeft);
      const cdp = await context.newCDPSession(page);
      const y = canvas.y + 72 + 8;
      const finger = (type: "touchStart" | "touchMove" | "touchEnd", x?: number) =>
        cdp.send("Input.dispatchTouchEvent", { type, touchPoints: x === undefined ? [] : [{ x, y }] });

      assert.equal(await across(), 0);
      await finger("touchStart", 120);
      await page.waitForFunction(() => {
        const el = document.querySelector("#caretOverlay") as HTMLTextAreaElement;
        return el.selectionStart < el.selectionEnd;
      });
      await still(page);
      const [start, end] = await selection(page);
      assert.match(text.slice(start, end), /^\w+ ?$/);
      for (let x = 135; x <= 300; x += 15) await finger("touchMove", x);
      await page.waitForFunction(
        before => (document.querySelector("#caretOverlay") as HTMLTextAreaElement).selectionEnd > before + 10, end);
      await finger("touchEnd");
      await still(page);
      const grown = await selection(page);
      assert.equal(grown[0], start);
      assert.ok(grown[1] > end + 10, "the selection stays as the finger left it");
      assert.equal(await across(), 0, "the page did not move");

      // The same finger, without a rest.
      await finger("touchStart", 300);
      for (let x = 285; x >= 120; x -= 15) await finger("touchMove", x);
      await finger("touchEnd");
      await page.waitForFunction(() => document.querySelector("#pdfViewport")!.scrollLeft > 50);
      await still(page);
      assert.deepEqual(await selection(page), grown, "nothing else is selected");
    });
  }

  for (const [lang, width] of [["en", 390], ["ar", 360]] as const) {
    test(`${name} ${lang} a page fits a screen of ${width} pixels, and every tap is on its letter at every size`, async t => {
      const { origin } = await serve(t);
      const browser = await engine.launch();
      t.after(() => browser.close());
      const context = await browser.newContext({
        locale: "en-US", viewport: { width, height: 780 }, deviceScaleFactor: 2, reducedMotion: "reduce", hasTouch: true,
        acceptDownloads: true,
      });
      const page = await context.newPage();
      await page.goto(origin);
      await page.locator("#btnOpenMain").waitFor();
      await setLang(page, lang);
      await fingers(page);
      // Wide letters, so that a pixel more or less is still the same one.
      const [words, inside] = lang === "ar" ? ["شمس سمك ", 1] : ["women now mow ", 2];
      const text = words.repeat(60);
      const bytes = docx(paragraph(text, lang === "ar") +
        Array.from({ length: 60 }, (_, index) => paragraph(`Line ${index}`)).join(""));
      await openFile(page, "phone.docx", bytes);
      await nodeIs(page, 0, text);
      await rich(page, { rev: "0" });
      await still(page);
      const stage = page.locator("#pdfViewport");
      const zoomButton = page.locator("#richZoom");
      const fit = () => stage.evaluate(el => ({
        state: el.getAttribute("data-fits"), zoom: Number(el.getAttribute("data-zoom")), left: Number(el.getAttribute("data-left")),
      }));
      const scroll = async () => Number(await page.locator("#enginePanel").getAttribute("data-engine-scroll"));
      const view = async () => (await stage.boundingBox())!;
      const inView = async (what: string) => {
        const [caret, seen] = [await caretBox(page), await view()];
        assert.ok(caret.x >= seen.x - 1 && caret.x + caret.width <= seen.x + seen.width + 1 &&
          caret.y >= seen.y - 1 && caret.y + caret.height <= seen.y + seen.height + 1,
          `${what}: the caret at ${JSON.stringify(caret)} is not in ${JSON.stringify(seen)}`);
      };
      /** One canvas pixel for each of the screen, and the picture is where it belongs. */
      const sharp = async (what: string) => {
        const [pixels, moved] = await page.locator("#engineCanvas").evaluate((el: HTMLCanvasElement) =>
          [el.width / el.clientWidth, getComputedStyle(el).transform] as const);
        assert.ok(Math.abs(pixels - 2) < 0.01, `${what}: ${pixels}`);
        assert.equal(moved, "none", what);
      };
      /** A tap where the caret is drawn brings it back there, from another place. */
      const lands = async (what: string) => {
        for (const time of [0, 3, 20]) {
          const wanted = time * words.length + inside;
          await select(page, wanted);
          await still(page);
          assert.deepEqual(await selection(page), [wanted, wanted], what);
          await inView(what);
          const to = await caretBox(page);
          await select(page, wanted + 2 * words.length);
          await still(page);
          await select(page, wanted);
          await still(page);
          const [box, old, line] = [await caretBox(page), await fit(), await scroll()];
          assert.ok(Math.abs(box.x - to.x) < 1 || old.state === "zoomed", what);
          await key(page, "ArrowDown");
          await still(page);
          // The view may have gone along.
          const now = await fit();
          const x = box.x + box.width / 2 - (now.left - old.left) * now.zoom;
          const y = box.y + box.height / 2 - (await scroll() - line) * now.zoom;
          assert.ok((await caretBox(page)).y > y, what);
          await page.touchscreen.tap(x, y);
          await page.waitForFunction(at =>
            (document.querySelector("#caretOverlay") as HTMLTextAreaElement).selectionStart === at, wanted)
            .catch(async () => assert.fail(`${what}: tapped at ${wanted}, and the caret is at ${await selection(page)}`));
          await still(page);
          assert.deepEqual(await selection(page), [wanted, wanted], what);
        }
      };
      /** What fingers do, in one go: on a slow computer they would rest in between. */
      const finger = (...steps: ["down" | "move" | "up", number, number, number][]) =>
        page.locator("#engineCanvas").evaluate((canvas, steps) => {
          for (const [kind, id, x, y] of steps) {
            canvas.dispatchEvent(new PointerEvent("pointer" + kind, {
              pointerId: id, pointerType: "touch", isPrimary: id === 7, bubbles: true, clientX: x, clientY: y,
            }));
          }
        }, steps);

      // Whole lines are in view, larger than the whole page would be.
      const opened = await fit();
      const room = (await view()).width;
      assert.equal(opened.state, "fitted");
      assert.ok(opened.zoom > room / 816 * 1.1 && opened.zoom < 1, JSON.stringify(opened));
      assert.equal(await page.locator("#caretOverlay:focus").count(), 0, "it waits for a tap");
      await sharp("opened");
      const seen = await view();
      await page.touchscreen.tap(seen.x + seen.width / 2, seen.y + (72 + 8) * opened.zoom);
      await page.locator('#caretOverlay:focus[data-block="0"]').waitFor();
      for (const end of ["Home", "End"]) {
        await key(page, end);
        await still(page);
        await inView(end);
        assert.deepEqual(await fit(), opened, end + ": nothing moved");
      }
      assert.ok(await stage.evaluate(el => el.scrollWidth <= el.clientWidth), "nothing to move sideways");
      await lands("fitted");

      // The text stays under the finger.
      await key(page, "Control+Home");
      await still(page);
      const middle = [seen.x + seen.width / 2, seen.y + seen.height / 2] as const;
      let before = await caretBox(page);
      await finger(["down", 7, ...middle], ["move", 7, middle[0] + 3, middle[1] - 12],
        ["move", 7, middle[0] + 3, middle[1] - 40], ["up", 7, middle[0] + 3, middle[1] - 40]);
      await still(page);
      let after = await caretBox(page);
      assert.ok(Math.abs(before.y - after.y - 40) < 2, `${before.y} to ${after.y}`);
      assert.deepEqual(await fit(), opened, "the fitted page does not go aside");
      await sharp("scrolled");

      // Two fingers make it larger around them.
      before = after;
      await finger(["down", 7, middle[0] - 40, middle[1]], ["down", 8, middle[0] + 40, middle[1]],
        ["move", 7, middle[0] - 90, middle[1]], ["move", 8, middle[0] + 102, middle[1]]);
      await page.locator('#pdfViewport[data-fits="zoomed"]').waitFor();
      await finger(["up", 8, middle[0] + 102, middle[1]], ["up", 7, middle[0] - 90, middle[1]]);
      await still(page);
      const larger = await fit();
      assert.ok(Math.abs(larger.zoom / opened.zoom - 2.4) < 0.01, JSON.stringify(larger));
      after = await caretBox(page);
      assert.ok(Math.abs(middle[1] + (before.y - middle[1]) * 2.4 - after.y) < 3, `${before.y} to ${after.y}`);
      await sharp("larger");
      await lands("larger");
      // One finger takes it across, and both ends of a line come into view with the caret.
      const across = (await fit()).left;
      const by = across > 100 ? 60 : -60;
      await finger(["down", 7, ...middle], ["move", 7, middle[0] + by / 2, middle[1]],
        ["move", 7, middle[0] + by, middle[1]], ["up", 7, middle[0] + by, middle[1]]);
      await still(page);
      assert.ok(Math.abs(across - (await fit()).left - by / larger.zoom) < 2);
      for (const end of ["Home", "End", "Home"]) {
        await key(page, end);
        await still(page);
        await inView("larger, " + end);
      }

      // A finger that rests selects the word under it.
      await select(page, inside);
      await still(page);
      const word = await caretBox(page);
      await finger(["down", 7, word.x, word.y + word.height / 2]);
      await page.waitForFunction(() => {
        const el = document.querySelector("#caretOverlay") as HTMLTextAreaElement;
        return el.selectionStart < el.selectionEnd;
      });
      await finger(["up", 7, word.x, word.y + word.height / 2]);
      await still(page);
      const chosen = await selection(page);
      assert.ok(chosen[0] === 0 && [words.indexOf(" "), words.indexOf(" ") + 1].includes(chosen[1]), String(chosen));
      const drawn = (await page.locator("#docSelection").boundingBox())!;
      assert.ok(word.x >= drawn.x - 1 && word.x <= drawn.x + drawn.width + 1, "it is drawn over the word");

      // Turned, a page that was made larger stays so. The button fits it again.
      await page.setViewportSize({ width: 780, height: 390 });
      await page.waitForFunction(old => document.querySelector("#pdfViewport")!.clientWidth > old * 1.5, room);
      await still(page);
      assert.equal((await fit()).zoom, larger.zoom);
      await page.setViewportSize({ width, height: 780 });
      await page.waitForFunction(old => Math.abs(document.querySelector("#pdfViewport")!.clientWidth - old) < 2, room);
      await still(page);
      assert.equal(await zoomButton.getAttribute("aria-label"), locales[lang].richFit);
      await zoomButton.click();
      await page.locator('#pdfViewport[data-fits="fitted"]').waitFor();
      await still(page);
      assert.deepEqual(await fit(), opened);
      await sharp("fitted again");

      // Turned while it is fitted, it is fitted to the new width.
      await page.setViewportSize({ width: 780, height: 390 });
      await page.waitForFunction(old => Number(document.querySelector("#pdfViewport")!.getAttribute("data-zoom")) > old * 1.2, opened.zoom);
      await still(page);
      assert.equal((await fit()).state, "fitted");
      await sharp("turned");
      await lands("turned");
      await page.setViewportSize({ width, height: 780 });
      await page.waitForFunction(old => Number(document.querySelector("#pdfViewport")!.getAttribute("data-zoom")) === old, opened.zoom);

      // Without two fingers the button makes it larger too.
      assert.equal(await zoomButton.getAttribute("aria-label"), locales[lang].richLarger);
      await zoomButton.click();
      await page.locator('#pdfViewport[data-fits="zoomed"]').waitFor();
      await still(page);
      assert.equal((await fit()).zoom, 1);
      await inView("after the button");
      await zoomButton.click();

      // None of it is in the file.
      assert.equal(await rev(page), 0);
      assert.deepEqual((await save(page)).bytes, bytes);
      // What is typed goes where the caret is, and the next document opens fitted.
      await select(page, 0);
      await still(page);
      await page.keyboard.type("x");
      await nodeIs(page, 0, "x" + text);
      await still(page);
      await inView("typed");
      assert.ok(await scroll() < 100);
    });
  }

  test(`${name} a page is fitted only where it is wider than a view that is used with fingers`, async t => {
    const { page } = await start(t, engine, paragraph("First"));
    const stage = page.locator("#pdfViewport");
    const plain = async (what: string) => {
      await still(page);
      assert.equal(await stage.getAttribute("data-fits"), null, what);
      assert.equal(await page.locator("#richZoom").isVisible(), false, what);
      assert.ok(await page.locator("#engineCanvas").evaluate(el => el.clientWidth >= 794), what);
    };
    await plain("a computer");
    await page.setViewportSize({ width: 390, height: 780 });
    await page.waitForFunction(() => document.querySelector("#pdfViewport")!.clientWidth < 400);
    await plain("a narrow window on a computer");
    await page.setViewportSize({ width: 1440, height: 1100 });
    await closeDocument(page);
    await fingers(page);
    await openFile(page, "wide.docx", docx(paragraph("Second")));
    await nodeIs(page, 0, "Second");
    await rich(page, { rev: "0" });
    await plain("a large screen for fingers");
  });

  if (engine === chromium) {
    test(`${name} real fingers move and enlarge a fitted page, and not the browser`, async t => {
      const { origin } = await serve(t);
      const browser = await engine.launch();
      t.after(() => browser.close());
      const context = await browser.newContext({
        locale: "en-US", viewport: { width: 390, height: 780 }, reducedMotion: "reduce", hasTouch: true, isMobile: true,
      });
      const page = await context.newPage();
      await page.goto(origin);
      await page.locator("#btnOpenMain").waitFor();
      const lines = Array.from({ length: 80 }, (_, index) => paragraph(`Line ${index} of a page on a phone`)).join("");
      await openFile(page, "phone.docx", docx(lines));
      await rich(page, { rev: "0" });
      await still(page);
      const stage = page.locator("#pdfViewport");
      await stage.and(page.locator('[data-fits="fitted"]')).waitFor();
      const zoom = async () => Number(await stage.getAttribute("data-zoom"));
      const cdp = await context.newCDPSession(page);
      const touch = (type: "touchStart" | "touchMove" | "touchEnd", ...points: [number, number][]) =>
        cdp.send("Input.dispatchTouchEvent", { type, touchPoints: points.map(([x, y], id) => ({ x, y, id })) });
      const { x, y } = (await stage.boundingBox())!;
      const [across, down] = [x + 180, y + 250];
      const opened = await zoom();
      await touch("touchStart", [across - 40, down], [across + 40, down]);
      for (let by = 50; by <= 80; by += 10) await touch("touchMove", [across - by, down], [across + by, down]);
      await touch("touchEnd");
      await still(page);
      assert.ok(Math.abs(await zoom() / opened - 2) < 0.05, `${opened} to ${await zoom()}`);
      assert.equal(await page.evaluate(() => visualViewport!.scale), 1, "the browser did not zoom");
      const left = Number(await stage.getAttribute("data-left"));
      await touch("touchStart", [across, down]);
      for (let by = 10; by <= 60; by += 10) await touch("touchMove", [across - by, down - by]);
      await touch("touchEnd");
      await still(page);
      assert.ok(Math.abs(Number(await stage.getAttribute("data-left")) - left - 60 / await zoom()) < 3);
      assert.ok(Number(await page.locator("#enginePanel").getAttribute("data-engine-scroll")) > 0);
      assert.equal(await page.locator("#caretOverlay:focus").count(), 0, "none of it was a tap");
    });
  }

  // The engine of a plain note takes any text, a form feed too, up to the size of a file.
  // So the refusal is said here in its place.
  test(`${name} what the engine refuses of a plain note is not said to be left out`, async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page } = await open(browser, origin);
    await page.locator("#fileInput").setInputFiles(
      { name: "note.txt", mimeType: "text/plain", buffer: Buffer.from("one") });
    const note = page.locator("#editorSurface");
    await note.waitFor();
    const engineIs = (sync: boolean) =>
      page.locator(`#enginePanel[data-engine-status="ready"][data-engine-sync="${sync}"]`).waitFor({ state: "attached" });
    await engineIs(true);
    const asks = () => page.evaluate(() => !window.dispatchEvent(new Event("beforeunload", { cancelable: true })));
    assert.equal(await asks(), false);
    await page.evaluate(() => {
      const post = Worker.prototype.postMessage as (...args: unknown[]) => void;
      Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
        const asked = new Uint8Array((args[0] as { header: ArrayBuffer }).header);
        // An edit is 5. The answer has the same envelope, then: failed, a conflict, for good.
        if (asked[34] !== 5) return post.apply(this, args);
        const header = new Uint8Array([...asked.slice(0, 34), 10, 8, 0]).buffer;
        setTimeout(() => this.dispatchEvent(new MessageEvent("message", { data: { header } })));
      } as typeof Worker.prototype.postMessage;
    });
    const text = "one two";
    await note.fill(text);
    // The engine has refused it.
    await engineIs(false);
    assert.equal(await note.inputValue(), text);
    assert.equal(await asks(), true, "it is not saved yet");
    const said = await page.locator("#statusFile").textContent() ?? "";
    assert.ok(![locales.en.richUntaken, locales.en.richRejected].some(words => said.includes(words)), said);
    const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    assert.equal(readFileSync(await file.path()).toString(), text);
    // A browser does not say whether a download arrived. So the note stays marked, and
    // leaving asks, as after every download.
    assert.equal(await page.locator("#modeChip.dirty").count(), 1);
    assert.equal(await asks(), true, "it may not have arrived");
  });
}
