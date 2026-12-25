/**
 * Files that are chosen when none can be opened at once: another one is being read, a file is
 * being saved, a word is composed, or the page asks about unsaved edits. Each opens, is listed,
 * or is named in a message. In all three engines.
 */

import assert from "node:assert/strict";
import { test, type TestContext } from "node:test";
import { type BrowserType, chromium, firefox, type Page, webkit } from "playwright";
import { portsDrawio, portsOpener } from "./diagram-kit.ts";
import { closeDocument, locales, open, serve, setLang } from "./nosos-kit.ts";
import { holdReads, type Lang } from "./nosos-typing-kit.ts";

type Texts = [name: string, text: string][];

async function launcher(t: TestContext, engine: BrowserType, lang: Lang = "en") {
  const { origin } = await serve(t);
  const browser = await engine.launch();
  t.after(() => browser.close());
  const { page } = await open(browser, origin);
  await setLang(page, lang);
  return page;
}

/** Choose files in the page's own field, or drop them on the launcher. A name is always the same file. */
const choose = (page: Page, files: Texts, how: "chosen" | "dropped" = "chosen") => page.evaluate(({ files, how }) => {
  const transfer = new DataTransfer();
  for (const [name, text] of files) transfer.items.add(new File([text], name, { lastModified: 1 }));
  if (how === "dropped") {
    document.querySelector("#dropzone")!.dispatchEvent(
      new DragEvent("drop", { dataTransfer: transfer, bubbles: true, cancelable: true }));
    return;
  }
  const field = document.querySelector<HTMLInputElement>("#fileInput")!;
  field.files = transfer.files;
  field.dispatchEvent(new Event("change", { bubbles: true }));
}, { files, how });

/** The browser's own picker gives these files, one for each time it is opened. */
const pickerGives = (page: Page, files: Texts) => page.evaluate(files => {
  Object.assign(window, {
    showOpenFilePicker: async () => {
      const [name, text] = files.shift()!;
      return [{ name, getFile: async () => new File([text], name, { lastModified: 1 }) }];
    },
  });
}, files);

const isOpen = async (page: Page, name: string, text: string) => {
  await page.waitForFunction(name => document.querySelector("#docFilename")?.textContent?.includes(name), name.split(".")[0]!);
  await page.waitForFunction(text => document.querySelector<HTMLTextAreaElement>("#editorSurface")?.value === text, text);
};

/** The message on the page has this in it. */
const says = async (page: Page, wanted: string) => {
  const said = () => page.locator("#toast").evaluate(el => el.textContent!.replace(/[\u2066-\u2069]/g, "").trim());
  await page.waitForFunction(wanted =>
    document.querySelector("#toast.show")?.textContent?.replace(/[\u2066-\u2069]/g, "").includes(wanted), wanted)
    .catch(async err => { throw new Error(`not said: ${wanted}\nbut: ${await said()}`, { cause: err }); });
};

/** The names in the list of files that wait, in their order. */
const waiting = (page: Page) => page.locator("#queuedFiles [data-queued-idx]").allTextContents();
const waits = (page: Page, names: string[]) => page.waitForFunction(names =>
  [...document.querySelectorAll("#queuedFiles [data-queued-idx]")].map(el => el.textContent).join() === names, names.join());

const question = (page: Page) => page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"]');
/** The question about unsaved edits is there, and it is about this file. */
const asksAbout = (page: Page, name: string, lang: Lang = "en") => page.waitForFunction(
  wanted => document.querySelector("#dirtyBody")?.textContent?.replace(/[\u2066-\u2069]/g, "") === wanted,
  (locales[lang].dirtyPromptBody as string).replace("{file}", name));

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  for (const lang of ["en", "ar"] as const) {
    const s = locales[lang] as Record<string, string>;
    const about = (key: string, ...files: string[]) =>
      s[key]!.replace("{files}", files.join(" · ")).replace("{file}", files[0]!).replace("{max}", "128");

    test(`${name} ${lang} while a file is read the buttons, the shortcut and the palette choose another one`, async t => {
      const page = await launcher(t, engine, lang);
      const ways: [string, () => Promise<unknown>][] = [
        ["top", () => page.locator("#btnOpenTop").click()],
        ["main", () => page.locator("#btnOpenMain").click()],
        ["key", () => page.keyboard.press("Control+o")],
        ["palette", async () => {
          await page.keyboard.press("Control+k");
          await page.locator("#commandInput:focus").waitFor();
          await page.locator("#commandInput").fill(s.openFile!);
          await page.keyboard.press("Enter");
        }],
      ];
      await pickerGives(page, ways.map(([way]) => [`${way}.txt`, way]));
      for (const [way, press] of ways) {
        const reads = await holdReads(page);
        await choose(page, [["first.txt", "first"]]);
        await reads.held();
        await press();
        await says(page, about("openWaits", `${way}.txt`));
        assert.equal(await page.locator("#editorView.active").count(), 0, "the first one is still being read");
        await reads.release();
        await isOpen(page, `${way}.txt`, way);
        assert.equal(await question(page).count(), 0);
        assert.deepEqual(await waiting(page), [], "nothing is left over");
        await closeDocument(page);
      }
      // A phone has no such picker: the page's own field opens.
      await page.evaluate(() => Object.assign(window, { showOpenFilePicker: undefined }));
      const reads = await holdReads(page);
      await choose(page, [["first.txt", "first"]]);
      await reads.held();
      const [chooser] = await Promise.all([page.waitForEvent("filechooser"), page.locator("#btnOpenMain").click()]);
      await chooser.setFiles({ name: "phone.txt", mimeType: "text/plain", buffer: Buffer.from("phone") });
      await says(page, about("openWaits", "phone.txt"));
      await reads.release();
      await isOpen(page, "phone.txt", "phone");
    });

    test(`${name} ${lang} a file that cannot be opened is named, also when another one opens`, async t => {
      const page = await launcher(t, engine, lang);
      const reads = await holdReads(page);
      await choose(page, [["first.txt", "first"]]);
      await reads.held();
      await choose(page, [["older.txt", "older"]], "dropped");
      await says(page, about("openWaits", "older.txt"));
      await choose(page, [["newest.pdf", "no PDF"]]);
      await reads.release();
      await isOpen(page, "older.txt", "older");
      await says(page, about("toastUnsupported", "newest.pdf"));
      // The same for files that are chosen together, and for one alone.
      await choose(page, [["bad.pdf", "no PDF"], ["good.txt", "good"], ["worse.pdf", "no PDF"]]);
      await isOpen(page, "good.txt", "good");
      await says(page, about("toastUnsupported", "bad.pdf", "worse.pdf"));
      await choose(page, [["alone.pdf", "no PDF"]]);
      await says(page, about("toastUnsupported", "alone.pdf"));
      await isOpen(page, "good.txt", "good");
      assert.deepEqual(await waiting(page), []);
    });

    test(`${name} ${lang} the question names its file, and files chosen meanwhile are asked about in turn`, async t => {
      const page = await launcher(t, engine, lang);
      await choose(page, [["mine.txt", "mine"]]);
      await isOpen(page, "mine.txt", "mine");
      await page.locator("#editorSurface").fill("mine, edited");
      await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
      const reads = await holdReads(page);
      await choose(page, [["one.txt", "one"]]);
      await reads.held();
      await choose(page, [["two.txt", "two"]]);
      await reads.release();
      await asksAbout(page, "one.txt", lang);
      // Another one while the question is open.
      await choose(page, [["three.txt", "three"]]);
      await says(page, about("openWaits", "three.txt"));
      await asksAbout(page, "one.txt", lang);
      await page.locator("#btnStay").click();
      await asksAbout(page, "three.txt", lang);
      await waits(page, ["one.txt", "three.txt", "two.txt"]);
      assert.equal(await page.locator("#editorSurface").inputValue(), "mine, edited");
      await question(page).locator(".btn-primary").click();
      await isOpen(page, "three.txt", "three");
      await waits(page, ["one.txt", "two.txt"]);
      assert.equal(await question(page).count(), 0);
      // A screen reader is told of the list.
      const list = page.locator('#queueLive[role="status"][aria-live="polite"]');
      assert.equal((await list.textContent())!.replace(/[\u2066-\u2069]/g, ""), `${s.queuedFiles} (2): one.txt · two.txt`);
    });

    test(`${name} ${lang} a file whose reading does not end is shown after 10 seconds and can be cancelled`, async t => {
      const page = await launcher(t, engine, lang);
      // What the page wants to do in 10 seconds is done when the test says so.
      await page.evaluate(() => {
        const timers = new Map<number, () => void>();
        const [set, clear] = [window.setTimeout.bind(window), window.clearTimeout.bind(window)];
        Object.assign(window, {
          setTimeout: (run: () => void, ms?: number, ...rest: unknown[]) => {
            const id = set(run, ms === 10_000 ? 2 ** 30 : ms, ...rest);
            if (ms === 10_000) timers.set(id, run);
            return id;
          },
          clearTimeout: (id: number) => { timers.delete(id); clear(id); },
          tenSeconds: () => { const all = [...timers.values()]; timers.clear(); all.forEach(run => run()); return all.length; },
        });
      });
      const tenSeconds = () => page.evaluate(() => (window as unknown as { tenSeconds: () => number }).tenSeconds());
      const slow = page.locator("#slowRead");
      // The start of a file is read, and then all of it: either can hang.
      for (const free of [0, 1]) {
        const reads = await holdReads(page, free);
        await choose(page, [["lost.txt", "lost"]]);
        await reads.held();
        assert.equal(await slow.count(), 0);
        assert.equal(await tenSeconds(), 1);
        await slow.waitFor();
        assert.equal((await slow.locator(".recovery-title").textContent())!.replace(/[\u2066-\u2069]/g, ""), about("openSlow", "lost.txt"));
        await slow.getByRole("button", { name: s.openStop!, exact: true }).click();
        await slow.waitFor({ state: "detached" });
        await says(page, about("openStopped", "lost.txt"));
        await page.locator("#btnOpenTop:focus").waitFor();
        // It is read after all, and that changes nothing.
        await reads.release();
        await choose(page, [["next.txt", "next"]]);
        await isOpen(page, "next.txt", "next");
        assert.deepEqual(await waiting(page), []);
        assert.equal(await tenSeconds(), 0, "no file is read for long");
        await closeDocument(page);
      }
      // One that was chosen meanwhile opens then, and the other is named.
      const reads = await holdReads(page);
      await choose(page, [["lost.txt", "lost"]]);
      await reads.held();
      await choose(page, [["next.txt", "next"]]);
      await tenSeconds();
      await page.locator("#btnStopRead").click();
      await slow.waitFor({ state: "detached" });
      await reads.release();
      await isOpen(page, "next.txt", "next");
      await says(page, about("openStopped", "lost.txt"));
    });

    test(`${name} ${lang} of more files than can wait those left out are named, and a file is listed once`, async t => {
      const page = await launcher(t, engine, lang);
      const many = Array.from({ length: 130 }, (_, i): Texts[number] => [`file${i}.txt`, String(i)]);
      await choose(page, many);
      await isOpen(page, "file0.txt", "0");
      await says(page, about("openNoRoom", "file128.txt", "file129.txt"));
      await waits(page, many.slice(1, 128).map(([name]) => name));
      // Chosen again, a file that waits opens and is no longer listed.
      await choose(page, [["file7.txt", "7"], ["file9.txt", "9"], ["file7.txt", "7"]]);
      await isOpen(page, "file7.txt", "7");
      const names = await waiting(page);
      assert.equal(names.length, 126);
      assert.equal(names.filter(name => name === "file7.txt").length, 0);
      assert.equal(names.filter(name => name === "file9.txt").length, 1);
    });
  }

  test(`${name} a file dropped while another is read opens after it`, async t => {
    const page = await launcher(t, engine);
    const reads = await holdReads(page);
    await choose(page, [["first.txt", "first"]], "dropped");
    await reads.held();
    await choose(page, [["second.txt", "second"]], "dropped");
    await reads.release();
    await isOpen(page, "second.txt", "second");
    assert.deepEqual(await waiting(page), []);
  });

  test(`${name} a file chosen while a word is composed opens when the word is done`, async t => {
    const page = await launcher(t, engine);
    await choose(page, [["first.txt", "first"]]);
    await isOpen(page, "first.txt", "first");
    const compose = (type: string) => page.locator("#editorSurface").evaluate(
      (area, type) => area.dispatchEvent(new CompositionEvent(type, { bubbles: true })), type);
    await compose("compositionstart");
    await choose(page, [["second.txt", "second"]]);
    await says(page, locales.en.openWaits.replace("{file}", "second.txt"));
    assert.match((await page.locator("#docFilename").textContent())!, /first/);
    await compose("compositionend");
    await isOpen(page, "second.txt", "second");
  });

  for (const fails of [false, true]) {
    test(`${name} a file chosen while one is saved opens after it, and how the save ended is still said${fails ? ", also when it failed" : ""}`, async t => {
      const page = await launcher(t, engine);
      await page.evaluate(fails => {
        const state = { text: "note" };
        const note = {
          name: "note.txt",
          getFile: async () => new File([state.text], "note.txt", { lastModified: 1 }),
          isSameEntry: async (other: unknown) => other === note,
          queryPermission: async () => "granted",
          createWritable: async () => {
            let pending = "";
            return {
              write: async (bytes: Uint8Array) => { pending = new TextDecoder().decode(bytes); },
              close: async () => { if (fails) throw Error("close"); state.text = pending; },
              abort: async () => {},
            };
          },
        };
        const next = { name: "next.txt", getFile: async () => new File(["next"], "next.txt", { lastModified: 1 }) };
        const picks = [note, next];
        Object.assign(window, {
          saved: state,
          showOpenFilePicker: async () => [picks.shift()],
          showSaveFilePicker: () => new Promise(done => Object.assign(window, { letGo: () => done(note) })),
        });
      }, fails);
      await page.locator("#btnOpenTop").click();
      await isOpen(page, "note.txt", "note");
      await page.locator("#editorSurface").fill("note, edited");
      await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
      await page.locator("#btnSaveTop").click();
      await page.waitForFunction(() => "letGo" in window);
      await page.locator("#btnOpenTop").click();
      await says(page, locales.en.openWaits.replace("{file}", "next.txt"));
      await isOpen(page, "note.txt", "note, edited");
      await page.evaluate(() => (window as unknown as { letGo: () => void }).letGo());
      if (fails) {
        // What was typed is in no file, so it is not replaced without the question.
        await asksAbout(page, "next.txt");
        await says(page, locales.en.saveFailed);
        assert.equal(await page.locator("#editorSurface").inputValue(), "note, edited");
      } else {
        await isOpen(page, "next.txt", "next");
        await says(page, locales.en.toastSaved);
        assert.equal(await question(page).count(), 0);
      }
      const saved = await page.evaluate(() => (window as unknown as { saved: { text: string } }).saved.text);
      assert.equal(saved, fails ? "note" : "note, edited");
    });
  }

  test(`${name} a size that is being typed is not lost to a file that opens by itself`, async t => {
    const { page, open } = await portsOpener(engine)(t);
    const reads = await holdReads(page);
    await page.locator("#fileInput").setInputFiles({
      name: "other.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: portsDrawio,
    });
    await reads.held();
    const size = page.locator("#shapeSize");
    await size.click();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("31");
    await page.locator("#shapeSize[data-begun]").waitFor();
    assert.equal(await page.locator("#modeChip.dirty").count(), 0, "nothing marks the size yet");
    await reads.release();
    await asksAbout(page, "other.drawio");
    await page.locator("#btnStay").click();
    await question(page).waitFor({ state: "detached" });
    await page.locator(open).waitFor();
    assert.equal(await size.inputValue(), "31");
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
  });
}
