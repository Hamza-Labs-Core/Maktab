/**
 * Files that are chosen when none can be opened at once: another one is being read, a file is
 * being saved, a word is composed, or the page asks about unsaved edits. Each opens, is listed,
 * or is named in a message. In all three engines.
 */

import assert from "node:assert/strict";
import { test, type TestContext } from "node:test";
import { type BrowserType, chromium, firefox, type Page, webkit } from "playwright";
import { unpack } from "../../crates/maktab-web/js/recovery.mjs";
import { portsDrawio, portsOpener } from "./diagram-kit.ts";
import { closeDocument, locales, open, presented, rev, serve, setLang } from "./nosos-kit.ts";
import { holdReads, type Lang } from "./nosos-typing-kit.ts";
import { breakWorker, holdWorker } from "./scene-kit.ts";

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
  await page.waitForFunction(([stem, value]) =>
    document.querySelector("#docFilename")?.textContent?.includes(stem!) &&
    document.querySelector<HTMLTextAreaElement>("#editorSurface")?.value === value, [name.split(".")[0]!, text])
    .catch(async cause => {
      const state = await page.evaluate(() => ({
        hasName: Boolean(document.querySelector("#docFilename")?.textContent),
        characters: document.querySelector<HTMLTextAreaElement>("#editorSurface")?.value.length,
        question: !!document.querySelector('.confirm-dialog[aria-labelledby="dirtyTitle"]'),
        waiting: document.querySelector("#queuedFiles")?.childElementCount,
        hasMessage: Boolean(document.querySelector("#toast")?.textContent),
      }));
      throw new Error("Open timed out " + JSON.stringify(state), { cause });
    });
};

/**
 * The message on the page has this in it, and all of it is seen. One that is not urgent does
 * not interrupt, and a "quiet" one is in the status bar only.
 */
const says = async (page: Page, wanted: string, how: "assertive" | "polite" | "quiet" = "assertive") => {
  const said = () => page.locator("#toast").evaluate(el => el.textContent!.replace(/[\u2066-\u2069]/g, "").trim());
  await page.waitForFunction(([wanted, how]) => {
    const toast = document.querySelector("#toast")!;
    const { left, top, right, bottom } = toast.getBoundingClientRect();
    const isSeen = getComputedStyle(toast).opacity === "1" && left >= 0 && top >= 0 &&
      right <= innerWidth && bottom <= innerHeight && toast.scrollWidth <= toast.clientWidth;
    return toast.textContent!.replace(/[\u2066-\u2069]/g, "").includes(wanted!) && isSeen === (how !== "quiet") &&
      document.querySelector("footer.statusbar")?.getAttribute("aria-live") === (how === "assertive" ? how : "polite");
  }, [wanted, how])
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

/** What the page wants to do in 10 seconds is done when the returned function is called. It gives how much that was. */
async function holdTenSeconds(page: Page) {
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
  return () => page.evaluate(() => (window as unknown as { tenSeconds: () => number }).tenSeconds());
}

/**
 * The first file the picker gives is note.txt, which can be written, and the second next.txt.
 * A save waits until `letGo`, and ends in an error if it `fails`. `saved` is what the file has.
 */
async function pickNoteAndNext(page: Page, fails = false) {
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
  return {
    save: async () => {
      await page.locator("#btnSaveTop").click();
      await page.waitForFunction(() => "letGo" in window);
    },
    letGo: () => page.evaluate(() => (window as unknown as { letGo: () => void }).letGo()),
    saved: () => page.evaluate(() => (window as unknown as { saved: { text: string } }).saved.text),
  };
}

/** The file with this name that was chosen before is another one on the disk now. */
const change = (page: Page, name: string) => page.evaluate(name => {
  // A browser refuses to read a file that is not as it was when it was chosen.
  const refuse = () => Promise.reject(new DOMException("changed", "NotReadableError"));
  const [slice, read] = [Blob.prototype.slice, Blob.prototype.arrayBuffer];
  const gone = (file: Blob) => file instanceof File && file.name === name && file.lastModified === 1;
  Blob.prototype.slice = function (this: Blob, ...part: Parameters<Blob["slice"]>) {
    const start = slice.apply(this, part);
    return gone(this) ? Object.assign(start, { arrayBuffer: refuse }) : start;
  };
  Blob.prototype.arrayBuffer = function (this: Blob) { return gone(this) ? refuse() : read.call(this); };
}, name);

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  for (const lang of ["en", "ar"] as const) {
    const s = locales[lang] as Record<string, string>;
    const about = (key: string, ...files: string[]) =>
      s[key]!.replace("{files}", files.join(" · ")).replace("{file}", files[0]!).replace("{max}", "128");

    test(`${name} ${lang} reopen a local recovery bundle as a new document`, async t => {
      const page = await launcher(t, engine, lang);
      const original = "first";
      const draft = "مسودة 🙂";
      const head = JSON.stringify({ version: 1, format: "plain_text",
        originalBytes: Buffer.byteLength(original), draftBytes: Buffer.byteLength(draft) });
      await choose(page, [["maktab-recovery.bin", head + "\n" + original + draft]]);
      const dialog = page.locator("dialog[open]");
      assert.equal(await dialog.locator("a").getAttribute("download"), "original.txt");
      await dialog.getByRole("button").first().click();
      await isOpen(page, "recovered.txt", draft);
      assert.equal(await dialog.count(), 0);
    });

    test(`${name} ${lang} the share panel gets the open document with the edits, and nothing without one`, async t => {
      const page = await launcher(t, engine, lang);
      const copy = () => page.evaluate(() => {
        const bytes = (globalThis as unknown as { maktabLocalCopy(): Uint8Array | null }).maktabLocalCopy();
        return bytes && [...bytes];
      });
      /** The engine starts a moment after the text is on the screen. */
      const holding = async (right: (data: ReturnType<typeof unpack>) => boolean) => {
        for (let i = 0; ; i++) {
          const bytes = await copy(), data = bytes && unpack(Uint8Array.from(bytes));
          if (data && right(data)) return data;
          assert.ok(i < 100, "the launcher gives the document with its edits");
          await page.waitForTimeout(50);
        }
      };
      assert.equal(await copy(), null);
      await choose(page, [["notes.txt", "first"]]);
      await isOpen(page, "notes.txt", "first");
      const untouched = await holding(() => true);
      assert.equal(new TextDecoder().decode(untouched.original), "first");
      assert.deepEqual([untouched.app, untouched.ext, untouched.count], ["nosos", "txt", 0]);
      await page.locator("#editorSurface").press("End");
      await page.keyboard.type(" مرحبا");
      const edited = await holding(data => data.count! > 0);
      assert.equal(new TextDecoder().decode(edited.original), "first");
      assert.ok(edited.operations!.length > 0);
    });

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
        await says(page, about("openWaits", `${way}.txt`), "polite");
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
      await says(page, about("openWaits", "phone.txt"), "polite");
      await reads.release();
      await isOpen(page, "phone.txt", "phone");
    });

    test(`${name} ${lang} a file that cannot be opened is named, also when another one opens`, async t => {
      const page = await launcher(t, engine, lang);
      const reads = await holdReads(page);
      await choose(page, [["first.txt", "first"]]);
      await reads.held();
      await choose(page, [["older.txt", "older"]], "dropped");
      await says(page, about("openWaits", "older.txt"), "polite");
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
      await says(page, about("openWaits", "three.txt"), "polite");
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
      const tenSeconds = await holdTenSeconds(page);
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
      await says(page, about("openTwice", "file7.txt"));
      const names = await waiting(page);
      assert.equal(names.length, 126);
      assert.equal(names.filter(name => name === "file7.txt").length, 0);
      assert.equal(names.filter(name => name === "file9.txt").length, 1);
    });
  }

  test(`${name} Cancel is for all files that were chosen together`, async t => {
    const page = await launcher(t, engine);
    const tenSeconds = await holdTenSeconds(page);
    const stopped = (...files: string[]) => locales.en.openStopped.replace("{files}", files.join(" · "));
    const stop = page.locator("#btnStopRead");
    const files: Texts = [["one.txt", "one"], ["two.txt", "two"], ["three.txt", "three"]];
    let reads = await holdReads(page);
    await choose(page, files);
    await reads.held();
    await tenSeconds();
    await stop.click();
    await says(page, stopped("one.txt", "two.txt", "three.txt"));
    assert.deepEqual(await waiting(page), []);
    await reads.release();
    // What was read before is listed, and does not open by itself.
    reads = await holdReads(page, 1);
    await choose(page, files);
    await reads.held();
    await tenSeconds();
    await stop.click();
    await says(page, stopped("two.txt", "three.txt"));
    await waits(page, ["one.txt"]);
    await reads.release();
    await page.waitForTimeout(100);
    assert.equal(await page.locator("#editorView.active").count(), 0);
    await page.locator("#queuedFiles [data-queued-idx]").click();
    await isOpen(page, "one.txt", "one");
  });

  test(`${name} the picker can be open while a file opens, while the question appears, and can be left`, async t => {
    const page = await launcher(t, engine);
    await page.evaluate(() => Object.assign(window, {
      showOpenFilePicker: () => new Promise((done, fail) => Object.assign(window, {
        pick: (name: string) => done([{ name, getFile: async () => new File([name], name, { lastModified: 1 }) }]),
        leave: () => fail(new DOMException("left", "AbortError")),
      })),
    }));
    const pick = (name: string) => page.evaluate(name => (window as unknown as { pick: (name: string) => void }).pick(name), name);
    const press = () => page.locator("#btnOpenTop").click();

    // Left while a file is read: that one opens, and nothing is said about the picker.
    let reads = await holdReads(page);
    await choose(page, [["first.txt", "first"]]);
    await reads.held();
    await press();
    await page.evaluate(() => (window as unknown as { leave: () => void }).leave());
    assert.equal(await page.locator("#editorView.active").count(), 0, "it is still being read");
    await reads.release();
    await isOpen(page, "first.txt", "first");
    await says(page, locales.en.toastOpened, "quiet");

    // A file opens behind the picker. A second press says why no second picker comes.
    await press();
    await press();
    await says(page, locales.en.saveBusy);
    await choose(page, [["behind.txt", "behind"]]);
    await isOpen(page, "behind.txt", "behind");
    await pick("picked.txt");
    await isOpen(page, "picked.txt", "picked.txt");
    assert.equal(await question(page).count(), 0);

    // The question appears behind it. What is picked then waits for the answer.
    await page.locator("#editorSurface").fill("edited");
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
    await press();
    await choose(page, [["asked.txt", "asked"]]);
    await asksAbout(page, "asked.txt");
    await pick("late.txt");
    await says(page, locales.en.openWaits.replace("{file}", "late.txt"), "polite");
    await asksAbout(page, "asked.txt");
    await page.locator("#btnStay").click();
    await asksAbout(page, "late.txt");
    assert.equal(await page.locator("#editorSurface").inputValue(), "edited");
    await question(page).locator(".btn-primary").click();
    await isOpen(page, "late.txt", "late.txt");
    await waits(page, ["asked.txt"]);
  });

  test(`${name} a waiting file that changed on the disk is not called unsupported, and a fresh one takes its place`, async t => {
    const page = await launcher(t, engine);
    await choose(page, [["open.txt", "open"], ["old.txt", "old"], ["lost.txt", "lost"]]);
    await isOpen(page, "open.txt", "open");
    await waits(page, ["old.txt", "lost.txt"]);
    await change(page, "lost.txt");
    await page.locator("#queuedFiles [data-queued-idx]").nth(1).click();
    await says(page, locales.en.openUnreadable.replace("{files}", "lost.txt"));
    await waits(page, ["old.txt"]);
    await isOpen(page, "open.txt", "open");
    await change(page, "old.txt");
    await page.evaluate(() => {
      const transfer = new DataTransfer();
      transfer.items.add(new File(["fresh"], "old.txt", { lastModified: 2 }));
      const field = document.querySelector<HTMLInputElement>("#fileInput")!;
      field.files = transfer.files;
      field.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await isOpen(page, "old.txt", "fresh");
    assert.deepEqual(await waiting(page), []);
  });

  test(`${name} files of one name from the picker are told apart, and the same one is listed once`, async t => {
    const page = await launcher(t, engine);
    await page.evaluate(() => {
      const handle = (text: string) => {
        const self = {
          name: "same.txt",
          getFile: async () => new File([text], "same.txt", { lastModified: 1 }),
          isSameEntry: async (other: unknown) => other === self,
        };
        return self;
      };
      const [one, two] = [handle("one"), handle("two")];
      Object.assign(window, { showOpenFilePicker: async () => [one, two, one] });
    });
    await page.locator("#btnOpenTop").click();
    await isOpen(page, "same.txt", "one");
    await waits(page, ["same.txt"]);
    await says(page, locales.en.openTwice.replace("{files}", "same.txt"));
    await page.locator("#queuedFiles [data-queued-idx]").click();
    await isOpen(page, "same.txt", "two");
  });

  test(`${name} a file the browser does not hand over is named, and the others that were picked open`, async t => {
    const page = await launcher(t, engine);
    await page.evaluate(() => {
      const handle = (name: string, gone = false) => ({
        name,
        getFile: async () => {
          if (gone) throw new DOMException("gone", "NotFoundError");
          return new File([name], name, { lastModified: 1 });
        },
      });
      const picks = [[handle("gone.txt", true), handle("good.txt"), handle("other.txt")], [handle("alone.txt", true)],
        [handle("busy.txt", true)]];
      Object.assign(window, { showOpenFilePicker: async () => picks.shift() });
    });
    const unreadable = (file: string) => locales.en.openUnreadable.replace("{files}", file);
    await page.locator("#btnOpenTop").click();
    await isOpen(page, "good.txt", "good.txt");
    await says(page, unreadable("gone.txt"));
    await waits(page, ["other.txt"]);
    await page.locator("#btnOpenTop").click();
    await says(page, unreadable("alone.txt"));
    await isOpen(page, "good.txt", "good.txt");
    // While another file is read, it is said after that one opened.
    const reads = await holdReads(page);
    await choose(page, [["next.txt", "next"]]);
    await reads.held();
    await page.locator("#btnOpenTop").click();
    await reads.release();
    await isOpen(page, "next.txt", "next");
    await says(page, unreadable("busy.txt"));
    await waits(page, ["other.txt"]);
  });

  test(`${name} a waiting file that cannot be read stays if the browser knows that it is another one`, async t => {
    // The picker gives two files first, and then another one with the name of the second. If
    // `knows` is false the browser fails to tell files apart.
    const picks = (page: Page, knows: boolean) => page.evaluate(knows => {
      const handle = (name: string, text: string, lastModified: number) => {
        const self = {
          name,
          getFile: async () => new File([text], name, { lastModified }),
          isSameEntry: async (other: unknown) => {
            if (!knows) throw new DOMException("unknown", "InvalidStateError");
            return other === self;
          },
        };
        return self;
      };
      const all = [[handle("open.txt", "open", 1), handle("same.txt", "one", 1)], [handle("same.txt", "fresh", 2)]];
      Object.assign(window, { showOpenFilePicker: async () => all.shift() });
    }, knows);
    for (const [knows, left] of [[false, []], [true, ["same.txt"]]] as const) {
      const page = await launcher(t, engine);
      await picks(page, knows);
      await page.locator("#btnOpenTop").click();
      await isOpen(page, "open.txt", "open");
      await waits(page, ["same.txt"]);
      await change(page, "same.txt");
      await page.locator("#btnOpenTop").click();
      await isOpen(page, "same.txt", "fresh");
      assert.deepEqual(await waiting(page), left, `the browser knows: ${knows}`);
    }
  });

  test(`${name} on a phone it is seen in full that a file waits, also with a document open`, async t => {
    const page = await launcher(t, engine);
    await page.setViewportSize({ width: 390, height: 844 });
    await choose(page, [["first.txt", "first"]]);
    await isOpen(page, "first.txt", "first");
    const reads = await holdReads(page);
    await choose(page, [["second.txt", "second"]]);
    await reads.held();
    const long = `${"a_name_without_any_space_".repeat(4)}.txt`;
    await choose(page, [[long, "third"]]);
    await says(page, locales.en.openWaits.replace("{file}", long), "polite");
    await reads.release();
    await isOpen(page, long, "third");
    await says(page, locales.en.toastOpened, "quiet");
  });

  test(`${name} a word kept beside a plain text is not lost to a file that opens by itself, or to closing`, async t => {
    const page = await launcher(t, engine);
    const note = await pickNoteAndNext(page);
    const area = page.locator("#editorSurface");
    await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor();
    // The worker breaks with an edit, and that is given up in the middle of a word: the text
    // is another one than the word was begun in, so the word is kept beside it.
    await holdWorker(page);
    await area.fill("note one");
    await (await breakWorker(page)).go();
    await page.locator('#enginePanel[data-engine-status="ready"][data-engine-drafts="true"]').waitFor();
    const compose = (type: string, value: string) => area.evaluate((area: HTMLTextAreaElement, [type, value]) => {
      if (type === "compositionstart") area.dispatchEvent(new CompositionEvent(type, { bubbles: true }));
      area.value = value!;
      area.dispatchEvent(new InputEvent("input", { bubbles: true, isComposing: true }));
      if (type === "compositionend") area.dispatchEvent(new CompositionEvent(type, { bubbles: true }));
    }, [type, value]);
    await compose("compositionstart", "note one word");
    await page.locator("#engineDiscard").evaluate((button: HTMLButtonElement) => button.click());
    await isOpen(page, "note.txt", "note");
    await compose("compositionend", "note one word");
    const kept = async () => {
      await page.locator("#draftReview").waitFor({ state: "visible" });
      assert.equal((await page.locator("#draftText").textContent())!.trim(), "word");
    };
    await kept();

    await note.save();
    await page.locator("#btnOpenTop").click();
    await says(page, locales.en.openWaits.replace("{file}", "next.txt"), "polite");
    await note.letGo();
    await asksAbout(page, "next.txt");
    await says(page, `note.txt: ${locales.en.toastSaved}. ${locales.en.saveWithoutDraft}`);
    assert.equal(await page.locator("#modeChip.dirty").count(), 0, "all but the word is saved");
    await page.locator("#btnStay").click();
    await question(page).waitFor({ state: "detached" });
    await isOpen(page, "note.txt", "note");
    await kept();
    // The browser asks before its tab is closed, too.
    const tabAsks = () => page.evaluate(() => !dispatchEvent(new Event("beforeunload", { cancelable: true })));
    assert.equal(await tabAsks(), true, "the word would be lost with the tab");
    // Closing asks too, until the user gives the word up.
    await page.locator("#btnCloseDoc").click();
    await question(page).waitFor();
    assert.equal(await page.locator("#dirtyBody").textContent(), locales.en.closePrompt);
    await page.locator("#btnStay").click();
    await question(page).waitFor({ state: "detached" });
    await kept();
    await page.locator("#draftDiscard").click();
    await page.locator("#draftReview").waitFor({ state: "hidden" });
    assert.equal(await tabAsks(), false, "nothing is left to lose");
    await closeDocument(page);
  });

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
    await says(page, locales.en.openWaits.replace("{file}", "second.txt"), "polite");
    assert.match((await page.locator("#docFilename").textContent())!, /first/);
    await compose("compositionend");
    await isOpen(page, "second.txt", "second");
  });

  for (const fails of [false, true]) {
    test(`${name} a file chosen while one is saved opens after it, and how the save ended is still said${fails ? ", also when it failed" : ""}`, async t => {
      const page = await launcher(t, engine);
      const note = await pickNoteAndNext(page, fails);
      await page.locator("#editorSurface").fill("note, edited");
      await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
      // The mark comes before the worker has the edit, and until then the next file asks first.
      await presented(page, { rev: "1", sync: "true", drafts: "false" });
      await note.save();
      await page.locator("#btnOpenTop").click();
      await says(page, locales.en.openWaits.replace("{file}", "next.txt"), "polite");
      await isOpen(page, "note.txt", "note, edited");
      await note.letGo();
      if (fails) {
        // What was typed is in no file, so it is not replaced without the question.
        await asksAbout(page, "next.txt");
        await says(page, "note.txt: " + locales.en.saveFailed);
        assert.equal(await page.locator("#editorSurface").inputValue(), "note, edited");
      } else {
        await isOpen(page, "next.txt", "next");
        await says(page, "note.txt: " + locales.en.toastSaved, "polite");
        assert.equal(await question(page).count(), 0);
      }
      assert.equal(await note.saved(), fails ? "note" : "note, edited");
    });
  }

  test(`${name} a file chosen while one is saved asks first if the worker does not have the edit yet`, async t => {
    const page = await launcher(t, engine);
    const note = await pickNoteAndNext(page);
    await presented(page, { rev: "0", sync: "true", drafts: "false" });
    const release = await holdWorker(page);
    await page.locator("#editorSurface").fill("note, edited");
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
    await note.save();
    await page.locator("#btnOpenTop").click();
    await says(page, locales.en.openWaits.replace("{file}", "next.txt"), "polite");
    await note.letGo();
    await asksAbout(page, "next.txt");
    await says(page, "note.txt: " + locales.en.toastSaved, "polite");
    assert.equal(await rev(page), 0, "the worker has not answered");
    assert.equal(await note.saved(), "note, edited");
    await page.locator("#btnStay").click();
    await question(page).waitFor({ state: "detached" });
    await isOpen(page, "note.txt", "note, edited");
    // With the answer nothing is left to lose, and closing does not ask.
    assert.ok(await release() > 0, "the edit was on its way");
    await presented(page, { rev: "1", sync: "true", drafts: "false" });
    await closeDocument(page);
  });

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
