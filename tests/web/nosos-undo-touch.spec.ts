/**
 * Undo and redo in a document that is typed in on its page, a document that is used with
 * fingers, as on a phone, and what the engine refuses. In all three engines.
 *
 * A file of its own next to nosos-typing.spec.ts, so that each has its time.
 */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { chromium, firefox, webkit } from "playwright";
import {
  at, caretBox, closeDocument, documentXml, docx, drive, fingers, locales, nodeIs, open, openFile, overlay, paragraph, paragraphs, rev,
  revIs, rich, save, select, selectEnd, selection, serve, slowWorker, still, textOf,
} from "./nosos-kit.ts";
import { words, other, start, press, key } from "./nosos-typing-kit.ts";

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  for (const lang of ["en", "ar"] as const) {
    const rtl = lang === "ar";
    const word = words[lang];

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
    // A touch screen beside a mouse. On a phone the page is fitted: see nosos-fit.spec.ts.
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
      // A touch screen beside a mouse. On a phone the page is fitted: see nosos-fit.spec.ts.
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
