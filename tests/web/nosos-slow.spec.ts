/**
 * A document that is typed in while the engine is slow, not there yet or at work on a long
 * text: what was done keeps its order, and nothing of it is lost. Also how long a letter takes.
 * In all three engines.
 *
 * A file of its own next to nosos-typing.spec.ts, so that each has its time.
 */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { chromium, firefox, type Page, webkit } from "playwright";
import {
  at, caretBox, closeDocument, documentXml, docx, docxType, drive, fontPack, locales, nodeIs, open, openFile, overlay, paragraph, paragraphs, rev,
  rich, save, selection, serve, setLang, slowWorker, still, textOf, twoPages,
} from "./nosos-kit.ts";
import { holdWorker } from "./scene-kit.ts";
import { words, other, pasteText, start, key } from "./nosos-typing-kit.ts";

/**
 * What is read of a file from now on waits, after the first `free` reads. Gives how to wait
 * until something does, and how to let it go on.
 */
async function holdReads(page: Page, free = 0) {
  await page.evaluate(free => {
    const read = Blob.prototype.arrayBuffer;
    const held: Array<() => void> = [];
    const state = window as unknown as { __reads: () => number; __read: () => void };
    state.__reads = () => held.length;
    state.__read = () => {
      Blob.prototype.arrayBuffer = read;
      held.forEach(go => go());
    };
    Blob.prototype.arrayBuffer = function (this: Blob) {
      if (free-- > 0) return read.call(this);
      return new Promise<void>(done => held.push(done)).then(() => read.call(this));
    };
  }, free);
  return {
    held: () => page.waitForFunction(() => (window as unknown as { __reads: () => number }).__reads() > 0),
    release: () => page.evaluate(() => (window as unknown as { __read: () => void }).__read()),
  };
}

/** For a file that does not open: what the page shows, and whether it still draws and reads. */
const whyNotOpen = (page: Page) => page.evaluate(async () => {
  const within = (what: Promise<unknown>) => Promise.race([
    what.then(() => "yes", error => String(error)), new Promise(done => setTimeout(() => done("not in 2 s"), 2_000))]);
  return JSON.stringify({
    file: document.querySelector("#docFilename")?.textContent,
    toast: document.querySelector("#toast.show")?.textContent?.trim(),
    asks: document.querySelectorAll(".confirm-dialog").length,
    engine: { ...document.querySelector<HTMLElement>("#enginePanel")?.dataset },
    draws: await within(new Promise(requestAnimationFrame)),
    reads: await within(new Blob(["x"]).arrayBuffer()),
  });
});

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

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  test(`${name} a file that is read while a word is begun stays where it can be opened`, async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page } = await open(browser, origin);
    const choose = (name: string) => page.locator("#fileInput").setInputFiles({
      name, mimeType: "text/plain", buffer: Buffer.from(name),
    });
    await choose("first.txt");
    await page.locator("#editorSurface:focus").waitFor();
    // The start of the file is read, to see what it is, and then all of it.
    const reads = await holdReads(page, 1);
    await choose("second.txt");
    await reads.held();
    const compose = (type: string) => page.locator("#editorSurface").evaluate(
      (area, type) => area.dispatchEvent(new CompositionEvent(type, { bubbles: true })), type);
    await compose("compositionstart");
    await reads.release();
    const waits = page.locator("#queuedFiles").getByRole("button", { name: "second.txt", exact: true });
    await waits.waitFor();
    assert.match((await page.locator("#docFilename").textContent())!, /first/);
    await compose("compositionend");
    await waits.click();
    await page.waitForFunction(() => document.querySelector("#docFilename")?.textContent?.includes("second"));
    await waits.waitFor({ state: "detached" });
  });

  for (const lang of ["en", "ar"] as const) {
    const rtl = lang === "ar";
    const word = words[lang];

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

    test(`${name} ${lang} what is done before the first page is drawn is not done to another document`, async t => {
      const file = docx(paragraph(word, rtl) + paragraph(word, rtl));
      const began = Date.now();
      const times: string[] = [];
      const time = (what: string) => times.push(`${what} ${Date.now() - began} ms`);
      const { page } = await start(t, engine, file, lang);
      time("started");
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
        time("closed");
        const release = await holdWorker(page);
        await openFile(page, "first.docx", file);
        time("first open");
        await page.locator("#caretOverlay:focus").waitFor();
        time("with the keyboard");
        const canvas = (await page.locator("#engineCanvas").boundingBox())!;
        await page.mouse.click(canvas.x + canvas.width / 2, canvas.y + 200);
        await page.keyboard.press("ArrowLeft");
        await page.keyboard.type(text);
        await openFile(page, "second.docx", second);
        time("second chosen");
        return release;
      };

      // A press and an arrow are no work, so nothing is asked.
      let release = await early("");
      await page.waitForFunction(() => document.querySelector("#docFilename")?.textContent?.includes("second"))
        .catch(async cause => {
          throw new Error(`the second file is not open: ${await whyNotOpen(page)}; ${times.join(", ")}`, { cause });
        });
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

    test(`${name} ${lang} a file chosen while another is still being read opens after it`, async t => {
      const { page } = await start(t, engine, paragraph(word, rtl), lang);
      await closeDocument(page);
      const choose = (name: string, text: string) => page.locator("#fileInput").setInputFiles({
        name, mimeType: docxType, buffer: docx(paragraph(text, rtl)),
      });
      const reads = await holdReads(page);
      await choose("first.docx", word);
      await reads.held();
      await choose("second.docx", other[lang]);
      assert.equal(await page.locator("#editorView.active").count(), 0, "the first one is still being read");
      await reads.release();
      await page.waitForFunction(() => document.querySelector("#docFilename")?.textContent?.includes("second"));
      await nodeIs(page, 0, other[lang]);
      await rich(page, { rev: "0" });
      assert.equal(await page.locator(".confirm-dialog").count(), 0);
      assert.equal(await page.locator("#queuedFiles").count(), 0, "nothing is left over");
    });

    test(`${name} ${lang} of files chosen one after the other while one is read the newest opens and the others are listed`, async t => {
      const { page } = await start(t, engine, paragraph(word, rtl), lang);
      await closeDocument(page);
      const file = (name: string, text: string) => ({ name, mimeType: docxType, buffer: docx(paragraph(text, rtl)) });
      const choose = (...files: ReturnType<typeof file>[]) => page.locator("#fileInput").setInputFiles(files);
      const reads = await holdReads(page);
      await choose(file("first.docx", word), file("beside.docx", word));
      await reads.held();
      await choose(file("second.docx", `${word} 2`));
      await choose(file("third.docx", other[lang]));
      await reads.release();
      await page.waitForFunction(() => document.querySelector("#docFilename")?.textContent?.includes("third"));
      await nodeIs(page, 0, other[lang]);
      const waiting = (name: string) => page.locator("#queuedFiles").getByRole("button", { name, exact: true });
      await waiting("beside.docx").waitFor();
      await waiting("second.docx").waitFor();
      assert.equal(await page.locator("#queuedFiles [data-queued-idx]").count(), 2, "no other file waits");
      // It is there to be opened.
      await rich(page, { rev: "0" });
      await waiting("second.docx").click();
      await page.waitForFunction(() => document.querySelector("#docFilename")?.textContent?.includes("second"));
      await nodeIs(page, 0, `${word} 2`);
      await waiting("second.docx").waitFor({ state: "detached" });
      await waiting("beside.docx").waitFor();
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
  }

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
    const word = words[lang];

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
}
