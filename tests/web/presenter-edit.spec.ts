/**
 * Slides that are edited and saved: closing, what a file loses, fonts, the look of a shape and
 * its outline, undo, and a worker that breaks. In all three engines.
 *
 * A file of its own next to presenter.spec.ts, so that each has its time.
 */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { chromium, firefox, webkit, type Page } from "playwright";
import { auditIcons } from "./icons.ts";
import {
  boldHasMoreInk, inkOfFour, breakWorker, dragBy, holdWorker, nextSlideIsShown, num, openText, pressRecoverWhileItGetsReady,
  recoveryButtons, theKeysUndoAndRedo, pressStep, typeOver, waitNum, wholePage,
} from "./scene-kit.ts";
import { unzip } from "./nosos-kit.ts";
import {
  notesPptx, macrosPptx, fittedPptx, boldPptx, fieldsPptx, macrosFieldsPptx, fillsPptx, outlinesPptx, photosPptx, readDownload, closeDoc,
  SCENE, notesOpener,
} from "./presenter-kit.ts";

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();
  const openNotes = notesOpener(engine);

  test(name + " an edited deck asks before it is closed or replaced; a key on a selected shape types its text", async t => {
    const { page, open } = await openNotes(t);
    const dialog = page.getByRole("alertdialog", { name: /unsaved edits/i });
    const stay = dialog.getByRole("button", { name: "Stay on current file", exact: true });
    const text = page.locator("#sceneText");
    // A key pressed on the slide with a shape selected starts its text, as in PowerPoint.
    await page.locator("#pdfViewport").focus();
    await page.keyboard.press("7");
    await page.locator("#sceneText:focus").waitFor();
    assert.equal(await text.inputValue(), "7");
    await page.keyboard.type("ب");
    assert.equal(await text.inputValue(), "7ب");
    // Typed text counts as an edit, sent or not.
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
    await page.locator("#btnCloseDoc").click();
    await dialog.waitFor();
    await stay.click();
    await dialog.waitFor({ state: "hidden" });
    await page.locator(open).waitFor();

    // An edit made with a button.
    await page.locator("#shara2e7AddSlide").click();
    const edited = '#shara2e7Editor[data-deck-slides="4"]';
    await page.locator(edited).waitFor();
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
    // Opening another file asks first and keeps the edited deck when told to.
    await page.locator("#fileInput").setInputFiles({
      name: "notes.pptx",
      mimeType: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
      buffer: notesPptx,
    });
    await dialog.waitFor();
    await stay.click();
    await dialog.waitFor({ state: "hidden" });
    assert.equal(await page.locator(edited).count(), 1);
    // Closing asks too.
    await page.locator("#btnCloseDoc").click();
    await dialog.waitFor();
    await stay.click();
    await page.locator(edited).waitFor();

    // Saved as a presentation, it closes without asking.
    await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    await page.locator("#modeChip:not(.dirty)").waitFor({ state: "attached" });
    await page.locator("#btnCloseDoc").click();
    await page.locator("#btnOpenTop:focus").waitFor();
  });

  test(name + " Ctrl resizes a shape from its centre on the slide", async t => {
    const { page } = await openNotes(t);
    const box = "#shara2e7SelectionOverlay";
    await page.locator(box).waitFor();
    const read = async () => Promise.all(["x", "y", "w", "h"].map(k => num(page, box, "data-shape-" + k)));
    const [x, y, w, h] = await read();
    await dragBy(page, "#shara2e7ResizeHandle-e", 30, 0, { keys: ["Control"] });
    await page.waitForFunction(
      ([sel, before]) => Number(document.querySelector(sel as string)?.getAttribute("data-shape-w")) > (before as number) + 10,
      [box, w] as const,
    );
    const [x2, y2, w2, h2] = await read();
    assert.ok(x2 < x, "the left edge moves out too");
    assert.ok(Math.abs(x2 + w2 / 2 - (x + w / 2)) <= 2, `the centre stays: ${x + w / 2} then ${x2 + w2 / 2}`);
    assert.deepEqual([y2, h2], [y, h]);
  });

  /** Where the point (x, y) of a slide 960 wide is on the screen. */
  async function onSlide(page: Page, x: number, y: number): Promise<[number, number]> {
    const at = await wholePage(page);
    return [at.x + x * at.width / 960, at.y + y * at.width / 960];
  }

  test(name + " a connector is chosen at its line, and what lies under its box stays in reach", async t => {
    const { page, errors } = await openNotes(t, macrosPptx);
    const { box } = SCENE;
    for (const [x, y, w] of [[680, 460, 160], [300, 458, 800], [620, 480, 160], [680, 392, 800]] as const) {
      await page.mouse.click(...await onSlide(page, x, y));
      await waitNum(page, box, "data-shape-w", w);
    }
    // Far from the line, in its box, there is nothing: neither taken nor moved.
    const before = await num(page, box, "data-shape-x");
    const [x, y] = await onSlide(page, 200, 380);
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x + 60, y - 40, { steps: 5 });
    await page.mouse.up();
    await page.locator("#shara2e7ShapeList button").nth(5).click();
    await waitNum(page, box, "data-shape-w", 800);
    assert.equal(await num(page, box, "data-shape-x"), before);
    assert.deepEqual(errors, []);
  });

  test(name + " text at the bottom, sideways, upside down and in a growing box is typed where it is drawn", async t => {
    const { page, errors } = await openNotes(t, macrosPptx);
    const { list, box } = SCENE;
    const choose = async (i: number) => {
      await page.locator(list).nth(i).click();
      await page.waitForFunction(([sel, i]) =>
        document.querySelectorAll(sel as string)[i as number]?.getAttribute("aria-pressed") === "true", [list, i] as const);
      await openText(page);
      await page.locator('.scene-text[style*="opacity: 1"]').waitFor();
    };
    const read = () => page.evaluate(sel => {
      const rect = (el: Element) => {
        const { left, top, right, bottom, width, height } = el.getBoundingClientRect();
        return { left, top, right, bottom, width, height };
      };
      return {
        text: rect(document.querySelector("#sceneText")!),
        field: rect(document.querySelector(".scene-text")!),
        shape: rect(document.querySelector(sel)!),
        handles: [...document.querySelectorAll(sel + " .scene-resize-handle")].map(rect),
      };
    }, box);
    const middle = (r: { left: number; right: number; top: number; bottom: number }) =>
      [(r.left + r.right) / 2, (r.top + r.bottom) / 2] as const;

    await choose(1);
    const low = await read();
    assert.ok(low.text.top > middle(low.shape)[1], "at the bottom: " + JSON.stringify(low));
    assert.ok(Math.abs(low.shape.bottom - low.text.bottom) < 14, "at the bottom: " + JSON.stringify(low));
    await page.keyboard.press("Escape");

    await choose(2);
    const side = await read();
    assert.ok(side.text.height > side.text.width * 2, "sideways: " + JSON.stringify(side));
    for (const [i, at] of middle(side.field).entries()) {
      assert.ok(Math.abs(at - middle(side.shape)[i]!) < 3, "over its shape: " + JSON.stringify(side));
    }
    // Turned to the right, a text begins at the right side of its shape.
    assert.ok(middle(side.text)[0] > middle(side.shape)[0], "sideways: " + JSON.stringify(side));
    await page.keyboard.press("Escape");

    await choose(3);
    const down = await read();
    assert.ok(middle(down.text)[1] > middle(down.shape)[1], "upside down: " + JSON.stringify(down));
    await page.keyboard.press("Escape");

    // The outline and the field follow the box while it grows, and no handle is on a letter.
    await choose(0);
    const small = await read();
    const height = await num(page, box, "data-shape-h");
    await page.keyboard.press("End");
    for (const word of ["one", "two", "three"]) {
      await page.keyboard.press("Enter");
      await page.keyboard.type(word);
    }
    await page.waitForFunction(
      ([sel, was]) => Number(document.querySelector(sel as string)?.getAttribute("data-shape-h")) > (was as number) + 60,
      [box, height] as const);
    await page.waitForFunction(sel => {
      const field = document.querySelector(".scene-text")!.getBoundingClientRect();
      const shape = document.querySelector(sel)!.getBoundingClientRect();
      return Math.abs(field.height - shape.height) < 4 && Math.abs(field.top - shape.top) < 4;
    }, box);
    assert.ok(await page.locator("#sceneText:focus").count(), "it is still being typed");
    const tall = await read();
    assert.ok(tall.shape.height > small.shape.height + 30, JSON.stringify([small.shape, tall.shape]));
    assert.equal(tall.handles.length, 8);
    for (const handle of tall.handles) {
      // Browsers round these: Firefox puts a handle 0.00002 pixels into the box it touches.
      const { left, top, right, bottom } = handle;
      const { shape } = tall;
      assert.ok(
        right <= shape.left + 0.01 || left >= shape.right - 0.01 || bottom <= shape.top + 0.01 || top >= shape.bottom - 0.01,
        "a handle covers the text: " + JSON.stringify([handle, shape]));
    }
    await page.keyboard.press("Escape");
    await page.locator("#shara2e7Undo:enabled").click();
    await waitNum(page, box, "data-shape-h", height);
    assert.deepEqual(errors, []);
  });

  test(name + " a deck that loses its macros is saved only after a yes, asked once, in both languages", async t => {
    const { page, errors, load } = await openNotes(t);
    let downloads = 0;
    page.on("download", () => downloads++);
    const asked: string[] = [];
    let answer = false;
    page.on("dialog", dialog => {
      asked.push(dialog.message());
      return answer ? dialog.accept() : dialog.dismiss();
    });
    // notes.pptx loses nothing, and nothing is asked.
    await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    assert.deepEqual(asked, []);
    await closeDoc(page);
    await load(macrosPptx);
    const save = async () => {
      const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
      return readDownload(file);
    };
    // Nothing was changed: the file is written as it was, with its macros, and nothing is asked.
    assert.ok((await save()).equals(macrosPptx), "the same bytes");
    assert.deepEqual(asked, []);
    await typeOver(page, "an edit");
    await page.keyboard.press("Escape");
    downloads = 0;
    const no = async (word: RegExp) => {
      const count = asked.length;
      await Promise.all([page.waitForEvent("dialog"), page.locator("#btnSaveTop").click()]);
      assert.equal(asked.length, count + 1);
      assert.match(asked.at(-1)!, word);
    };
    await no(/• Macros/);
    await page.locator("#langToggle").click();
    await page.locator('html[lang="ar"]').waitFor();
    await no(/• وحدات الماكرو/);
    assert.equal(downloads, 0, "a no saves nothing");
    // The deck is still open and can be edited.
    await typeOver(page, "after the no");
    await page.keyboard.press("Escape");
    answer = true;
    const saved = await save();
    assert.equal(asked.length, 3);
    assert.ok(!saved.includes("vbaProject"), "the file is without the macros");
    // What was agreed to is not asked again, in no language, and another deck is asked about anew.
    await save();
    await page.locator("#langToggle").click();
    await page.locator('html[lang="en"]').waitFor();
    await save();
    assert.equal(asked.length, 3);
    await closeDoc(page);
    await load(macrosPptx);
    await typeOver(page, "another deck");
    await page.keyboard.press("Escape");
    await save();
    assert.equal(asked.length, 4);
    assert.deepEqual(errors, []);
  });

  test(name + " a slide that loses something new is asked about again, and never with an empty list", async t => {
    const { page, errors } = await openNotes(t, fieldsPptx);
    const asked: string[] = [];
    page.on("dialog", dialog => {
      asked.push(dialog.message());
      return dialog.accept();
    });
    const saved = async (questions: number, what: string) => {
      await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
      await page.locator("#modeChip:not(.dirty)").waitFor({ state: "attached" });
      assert.equal(asked.length, questions, what);
    };
    const write = async (i: number) => {
      await page.locator("#shara2e7ShapeList button").nth(i).click();
      await page.waitForFunction(i =>
        document.querySelectorAll("#shara2e7ShapeList button")[i]?.getAttribute("aria-pressed") === "true", i);
      await page.locator("#shara2e7EditText:enabled").waitFor();
      await typeOver(page, "12");
      await page.keyboard.press("Escape");
    };
    await saved(0, "nothing was changed");
    await write(0);
    await saved(1, "a slide number became text");
    await page.locator("#langToggle").click();
    await page.locator('html[lang="ar"]').waitFor();
    await saved(1, "agreed to in every language");
    await write(1);
    await saved(2, "the other one on the same slide");
    await page.locator("#shara2e7Undo:enabled").click();
    await saved(2, "taken back");
    await page.locator("#shara2e7ShapeList button").nth(1).click();
    await page.locator("#shara2e7DeleteShape:enabled").click();
    await page.waitForFunction(() => document.querySelectorAll("#shara2e7ShapeList button").length === 1);
    await saved(2, "deleted");
    for (const question of asked) assert.match(question, /•/, "it says what is lost");
    assert.deepEqual(errors, []);
  });

  test(name + " a deck edited while a save asks what it loses is not saved without the question", async t => {
    const { page, errors, load } = await openNotes(t, fieldsPptx);
    let downloads = 0;
    page.on("download", () => downloads++);
    const asked: string[] = [];
    page.on("dialog", dialog => {
      asked.push(dialog.message());
      return dialog.accept();
    });
    const save = async () => {
      await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
      await page.locator("#modeChip:not(.dirty)").waitFor({ state: "attached" });
    };
    const number = /• .*slide 1/;
    for (const [deck, lines] of [[fieldsPptx, [number]], [macrosFieldsPptx, [/• Macros/, number]]] as const) {
      if (deck !== fieldsPptx) {
        await closeDoc(page);
        await load(deck);
      }
      asked.length = 0;
      // This edit loses nothing and stays, so the deck is not the opened file after Undo:
      // that one would be written at once, without asking the worker.
      await page.locator("#pdfViewport").focus();
      await page.keyboard.press("ArrowRight");
      await page.locator("#shara2e7Undo:enabled").waitFor();
      await typeOver(page, "12");
      await page.keyboard.press("Escape");
      await page.locator("#shara2e7Undo:enabled").click();
      await page.locator("#shara2e7Redo:enabled").waitFor();
      downloads = 0;
      // Save, then the slide number is text again before the worker answers.
      const release = await holdWorker(page);
      await page.locator("#btnSaveTop").click();
      await page.locator("#shara2e7Redo:enabled").click();
      assert.deepEqual(asked, []);
      assert.equal(downloads, 0, "the save waits for the worker");
      const [file] = await Promise.all([page.waitForEvent("download"), release()]);
      assert.equal(asked.length, 1, "asked once, before the file is written");
      for (const line of lines) assert.match(asked[0]!, line);
      assert.ok(!(await readDownload(file)).includes("vbaProject"));
      await save();
      assert.equal(asked.length, 1, "agreed to");
      assert.equal(downloads, 2, "one file for each save");
    }
    // The same without a hurry: all that is lost is in one question.
    await closeDoc(page);
    await load(macrosFieldsPptx);
    asked.length = 0;
    await typeOver(page, "12");
    await page.keyboard.press("Escape");
    await save();
    assert.equal(asked.length, 1);
    assert.match(asked[0]!, /• Macros/);
    assert.match(asked[0]!, number);
    assert.deepEqual(errors, []);
  });

  test(name + " bold text on a slide has more ink than regular text, in Latin and Arabic", async t => {
    const { page, errors } = await openNotes(t, boldPptx);
    await boldHasMoreInk(page, SCENE.list, SCENE.box);
    // The field uses the same bold font, not a made-up one.
    await page.locator(SCENE.list).nth(1).click();
    await openText(page);
    await page.waitForFunction(() => ["400", "700", "400 700"].every(weight =>
      [...document.fonts].some(f => f.family.includes("Maktab") && f.status === "loaded" && f.weight.replace("normal", "400").replace(/^bold$/, "700") === weight)));
    assert.deepEqual(errors, []);
  });

  test(name + " a bold font that does not arrive leaves a deck with regular letters, and the next one has it", async t => {
    let arrive = () => {};
    const { page, errors, load } = await openNotes(t, boldPptx, new Promise<void>(done => { arrive = done; }));
    t.after(() => arrive());
    const [latin, latinBold] = await inkOfFour(page, SCENE.list, SCENE.box);
    assert.ok(Math.abs(latinBold - latin) < latin * 0.05, "regular letters: " + [latin, latinBold]);

    const late = page.waitForResponse(res => res.url().includes("/assets/pack-weights.") && res.ok());
    arrive();
    await (await late).finished();
    await closeDoc(page);
    await load(boldPptx);
    await boldHasMoreInk(page, SCENE.list, SCENE.box);
    assert.deepEqual(errors, []);
  });

  /** How far the upper half of the letters of the selected shape lies to the right of the
   * lower half, in pixels of the page the engine drew, and how much ink there is. */
  async function lean(page: Page) {
    return page.evaluate(sel => {
      const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
      const [on, at] = [canvas.getBoundingClientRect(), document.querySelector(sel)!.getBoundingClientRect()];
      const [kx, ky] = [canvas.width / on.width, canvas.height / on.height];
      const [w, h] = [Math.round((at.width - 12) * kx), Math.round((at.height - 12) * ky)];
      const { data } = canvas.getContext("2d")!.getImageData(
        Math.round((at.x - on.x + 6) * kx), Math.round((at.y - on.y + 6) * ky), w, h);
      const rows = Array.from({ length: h }, (_, y) => {
        let [ink, sum] = [0, 0];
        for (let x = 0; x < w; x += 1) {
          const dark = Math.abs(data[(y * w + x) * 4 + 1]! - data[1]!);
          if (dark > 40) [ink, sum] = [ink + dark, sum + dark * x];
        }
        return { ink, sum };
      }).filter(row => row.ink > 0);
      const middle = (part: typeof rows) =>
        part.reduce((all, row) => all + row.sum, 0) / part.reduce((all, row) => all + row.ink, 0);
      const half = Math.floor(rows.length / 2);
      return {
        lean: middle(rows.slice(0, half)) - middle(rows.slice(half)),
        ink: rows.reduce((all, row) => all + row.ink, 0),
      };
    }, SCENE.box);
  }

  test(name + " the look of a shape: each choice is seen, is one undo step and is saved, in both languages", async t => {
    const { page, errors, load } = await openNotes(t, boldPptx);
    const rev = () => num(page, "#shara2e7Editor", "data-deck-rev");
    const moved = (was: number) => page.waitForFunction(
      was => Number(document.querySelector("#shara2e7Editor")?.getAttribute("data-deck-rev")) === was + 1, was);
    const holds = (id: string, attr: string, want: string) => page.waitForFunction(
      ([id, attr, want]) => {
        const el = document.getElementById(id!) as HTMLInputElement | null;
        return (attr === "value" ? el?.value : el?.getAttribute(attr!)) === want;
      }, [id, attr, want] as const).catch(async (error: Error) => {
        // What the controls hold instead.
        const seen = await page.evaluate(() => [...document.querySelectorAll("#shapeTextGroup [id], #shapeLook [id]")].map(el =>
          [el.id, (el as HTMLInputElement).value, el.getAttribute("aria-pressed"), el.hasAttribute("disabled")].join(" ")));
        throw new Error(`${id} is not ${want}: ${error.message}\n${seen.join("\n")}`);
      });
    const type = async (id: string, text: string) => {
      await page.locator("#" + id).click();
      await page.keyboard.press("Control+a");
      await page.keyboard.type(text);
      await page.keyboard.press("Enter");
    };
    const press = (id: string) => page.locator("#" + id).click();
    const paint = async (id: string, color: string) => {
      await page.locator("#" + id).fill(color);
      await page.locator("#" + id).dispatchEvent("change");
    };

    await holds("shapeSize", "value", "32");
    // The fonts of the theme, by their names, as the desktop app shows them.
    await holds("shapeFont", "value", "DejaVu Sans");
    await holds("shapeArabicFont", "value", "Amiri");
    await holds("shapeFill", "value", "#eef2ff");
    await holds("shapeBold", "aria-pressed", "false");
    await holds("shapeAlignCenter", "aria-pressed", "true");
    assert.ok(await page.locator("#shapeNoOutline").isDisabled());

    // [what it does, where it shows, before, after]
    type Choice = [() => Promise<unknown>, string, string, string, string];
    const choices: Choice[] = [
      [() => page.locator("#shapeFont").selectOption("Arial"), "shapeFont", "value", "DejaVu Sans", "Arial"],
      [() => page.locator("#shapeArabicFont").selectOption("Sakkal Majalla"), "shapeArabicFont", "value", "Amiri", "Sakkal Majalla"],
      [() => type("shapeSize", "٤٠"), "shapeSize", "value", "32", "40"],
      [() => press("shapeSizeLarger"), "shapeSize", "value", "40", "42"],
      [() => press("shapeSizeSmaller"), "shapeSize", "value", "42", "40"],
      [() => press("shapeBold"), "shapeBold", "aria-pressed", "false", "true"],
      [() => press("shapeItalic"), "shapeItalic", "aria-pressed", "false", "true"],
      [() => press("shapeUnderline"), "shapeUnderline", "aria-pressed", "false", "true"],
      [() => paint("shapeTextColor", "#a00020"), "shapeTextColor", "value", "", "#a00020"],
      [() => press("shapeAlignRight"), "shapeAlignRight", "aria-pressed", "false", "true"],
      [() => paint("shapeFill", "#fff0c0"), "shapeFill", "value", "#eef2ff", "#fff0c0"],
      [() => paint("shapeOutline", "#0050c0"), "shapeOutline", "value", "#1c2026", "#0050c0"],
      [() => type("shapeLineWidth", "٢٫٢٥"), "shapeLineWidth", "value", "1.13", "2.25"],
    ];
    choices[8]![3] = await page.locator("#shapeTextColor").inputValue();
    for (const [choose, id, attr, before, after] of choices) {
      await holds(id, attr, before);
      const was = await rev();
      await choose();
      await holds(id, attr, after);
      await moved(was);
      // One Undo takes it back, and one Redo brings it again.
      await page.locator("#shara2e7Undo:enabled").click();
      await holds(id, attr, before);
      await moved(was + 1);
      await page.locator("#shara2e7Redo:enabled").click();
      await holds(id, attr, after);
      await moved(was + 2);
    }

    // A value that means nothing is refused in words, and changes nothing.
    const was = await rev();
    await type("shapeSize", "large");
    await holds("shapeSize", "value", "40");
    await page.getByText("Type a text size from 4 to 400.").first().waitFor({ state: "attached" });
    // The keys of PowerPoint, on the slide.
    await page.locator("#pdfViewport").focus();
    await page.keyboard.press("Control+b");
    await holds("shapeBold", "aria-pressed", "false");
    await moved(was);
    await page.keyboard.press("Control+b");
    await holds("shapeBold", "aria-pressed", "true");
    await moved(was + 1);

    // A value typed for one shape stays with it when another one is pressed.
    await page.locator("#shapeSize").click();
    await page.keyboard.press("Control+a");
    await page.keyboard.type("44");
    await page.locator(SCENE.list).nth(1).click();
    await holds("shapeSize", "value", "32");
    await page.locator(SCENE.list).nth(0).click();
    await holds("shapeSize", "value", "44");

    // What is drawn here comes first, and what is only saved says so, in both languages.
    for (const lang of ["ar", "en"]) {
      await page.evaluate(() => document.documentElement.lang) === lang
        || await page.locator(`#langToggle[data-lang="${lang}"]`).click();
      await page.locator(`html[lang="${lang}"]`).waitFor();
      const [only, note] = lang === "ar" ? ["يُحفظ ولا يظهر", "يُحفظ خط Arial في الملف"] : ["saved, not shown", "Arial is saved in the file"];
      await page.locator("#shapeFontNote").getByText(note).waitFor();
      for (const [id, shown] of [["shapeFont", "Carlito"], ["shapeArabicFont", "Noto Naskh Arabic"]]) {
        const names = await page.locator(`#${id} option`).evaluateAll(all => all.map(el => el.textContent ?? ""));
        assert.ok(names[0]!.includes(shown) && names[0] !== shown, names[0]);
        assert.equal(names[1], shown);
        assert.ok(names.length > 9 && names.slice(2).every(name => name.includes(only!)), names.join());
      }
      const ids = (await auditIcons(page, lang)).map(icon => icon.id);
      for (const id of ["shapeBold", "shapeItalic", "shapeUnderline", "shapeAlignLeft", "shapeNoFill", "shapeSizeLarger"]) {
        assert.ok(ids.includes(id), id);
      }
    }

    // Everything is inside its panel, on a wide and on a narrow screen, and works there.
    const outside = () => page.locator("#shapeLook").evaluate(form => {
      const box = form.getBoundingClientRect();
      return [...form.querySelectorAll("select, input, button")].filter(el => {
        const at = el.getBoundingClientRect();
        return at.left < box.left - 1 || at.right > box.right + 1 || at.width < 20;
      }).map(el => el.id);
    });
    assert.deepEqual(await outside(), []);
    await page.setViewportSize({ width: 390, height: 800 });
    assert.deepEqual(await outside(), []);
    await press("shapeAlignLeft");
    await holds("shapeAlignLeft", "aria-pressed", "true");
    await press("shapeUnderline");
    await holds("shapeUnderline", "aria-pressed", "false");
    await page.setViewportSize({ width: 1440, height: 1100 });

    const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    const saved = await readDownload(file);
    await closeDoc(page);
    await load(saved);
    for (const [id, attr, want] of [
      ["shapeFont", "value", "Arial"], ["shapeArabicFont", "value", "Sakkal Majalla"], ["shapeSize", "value", "44"],
      ["shapeBold", "aria-pressed", "true"], ["shapeItalic", "aria-pressed", "true"],
      ["shapeUnderline", "aria-pressed", "false"], ["shapeTextColor", "value", "#a00020"],
      ["shapeAlignLeft", "aria-pressed", "true"], ["shapeFill", "value", "#fff0c0"],
      ["shapeOutline", "value", "#0050c0"], ["shapeLineWidth", "value", "2.25"],
    ] as const) await holds(id, attr, want);
    assert.deepEqual(errors, []);
  });

  /** What a control of the selected shape holds, once it does. */
  const shows = (page: Page, id: string, want: string) => page.waitForFunction(
    ([id, want]) => (document.getElementById(id!) as HTMLInputElement | null)?.value === want, [id, want] as const);
  const pressed = (page: Page, id: string, want: string) => page.waitForFunction(
    ([id, want]) => document.getElementById(id!)?.getAttribute("aria-pressed") === want, [id, want] as const);
  const deckRev = (page: Page) => num(page, "#shara2e7Editor", "data-deck-rev");
  const isRev = (page: Page, rev: number) => page.waitForFunction(
    rev => Number(document.querySelector("#shara2e7Editor")?.getAttribute("data-deck-rev")) === rev, rev);

  test(name + " Ctrl+Z and Ctrl+Y undo and redo in a deck from every place but a field that is typed in or a show, in both languages", async t => {
    const { page, context, errors } = await openNotes(t, boldPptx);
    await theKeysUndoAndRedo(page, {
      undo: "shara2e7Undo", redo: "shara2e7Redo", area: "pageAreaSlide", remove: "#shara2e7DeleteShape",
      rev: () => deckRev(page), isRev: rev => isRev(page, rev),
      places: [SCENE.list, "#shara2e7SlideList .slide-select-btn", "#shara2e7AddShape", "#shapeFill", "#shapeSize", "#shapeFont"],
      size: "#shapeSize", typed: ["#shara2e7NotesInput"],
    });
    // In a show the keys are for the show.
    const shown = context.waitForEvent("page");
    await page.locator("#shara2e7PresentBtn").click();
    await (await shown).waitForLoadState("domcontentloaded");
    await page.locator('#presenterConsole[data-present-state="live"]').waitFor();
    await page.locator("#presenterConsole").focus();
    await pressStep(page, "Control+z", false);
    assert.deepEqual(errors, []);
  });

  test(name + " text in two sizes, a picture, a gradient and a pattern are named and changed without harm, in both languages", async t => {
    const { page, errors } = await openNotes(t, fillsPptx);
    const pick = async (i: number) => {
      await page.locator(SCENE.list).nth(i).click();
      await page.locator(`#shara2e7ShapeList li:nth-child(${i + 1}) button[aria-pressed="true"]`).waitFor();
    };
    const words = JSON.parse(readFileSync("crates/maktab-web/locales/en.json", "utf8"));
    const arabic = JSON.parse(readFileSync("crates/maktab-web/locales/ar.json", "utf8"));
    for (const [lang, say] of [["ar", arabic], ["en", words]] as const) {
      await page.evaluate(() => document.documentElement.lang) === lang
        || await page.locator(`#langToggle[data-lang="${lang}"]`).click();
      await page.locator(`html[lang="${lang}"]`).waitFor();
      for (const [i, key] of [[0, "shapeFillPicture"], [1, "shapeFillGradient"], [2, "shapeFillOther"], [4, "shapeNone"]] as const) {
        await pick(i);
        await page.locator("#shapeFillState").getByText(say[key], { exact: true }).waitFor();
      }
      // The shape with a thin outline is selected: both of its values can change.
      assert.equal(await page.locator("#shapeOutlineState").innerText(), "");
      assert.ok(await page.locator("#shapeOutline").isEnabled(), "a thin outline takes a color");
      assert.ok(await page.locator("#shapeLineWidth").isEnabled(), "and a width");
      await shows(page, "shapeLineWidth", "0.25");
      // One without an outline has no width to change.
      await pick(0);
      await shows(page, "shapeLineWidth", "");
      assert.ok(await page.locator("#shapeLineWidth").isDisabled());
    }

    // A color takes the place of the gradient, nothing takes the place of the picture, and
    // each is one undo step.
    for (const [i, key, act] of [
      [1, "shapeFillGradient", async () => {
        await page.locator("#shapeFill").fill("#10b981");
        await page.locator("#shapeFill").dispatchEvent("change");
        await shows(page, "shapeFill", "#10b981");
      }],
      [0, "shapeFillPicture", async () => {
        await page.locator("#shapeNoFill").click();
        await page.locator("#shapeFillState").getByText(words.shapeNone, { exact: true }).waitFor();
      }],
    ] as const) {
      await pick(i);
      await page.locator("#shapeFillState").getByText(words[key], { exact: true }).waitFor();
      const was = await deckRev(page);
      await act();
      await isRev(page, was + 1);
      await page.locator("#shara2e7Undo:enabled").click();
      await page.locator("#shapeFillState").getByText(words[key], { exact: true }).waitFor();
      await isRev(page, was + 2);
    }

    // A heading of 40 with text of 18: both get larger, and the small one never takes over.
    await pick(3);
    await shows(page, "shapeSize", "18+");
    await page.locator("#shapeSizeLarger").click();
    await shows(page, "shapeSize", "20+");
    await page.locator("#shapeSizeSmaller").click();
    await shows(page, "shapeSize", "18+");
    assert.deepEqual(errors, []);
  });

  // Chromium drops a download without a word when ten came in the second before it
  // (LocalFrame::ShouldThrottleDownload). No person saves that fast, but a test does.
  const saves = new WeakMap<Page, number[]>();
  const saveSoon = async (page: Page) => {
    const times = saves.get(page) ?? [];
    saves.set(page, times);
    const wait = (times.at(-10) ?? 0) + 1100 - Date.now();
    if (wait > 0) await page.waitForTimeout(wait);
    try {
      const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
      return file;
    } catch (error) {
      const state = await page.evaluate(() => ({
        toast: document.querySelector("#toast")?.textContent, disabled: document.querySelector("#btnSaveTop")?.hasAttribute("disabled"),
        rev: document.querySelector("#shara2e7Editor")?.getAttribute("data-deck-rev"),
        engine: document.querySelector("#enginePanel")?.getAttribute("data-engine-status"),
      }));
      throw new Error(`save ${times.length + 1} gave no file: ${JSON.stringify(state)}`, { cause: error });
    } finally {
      times.push(Date.now());
    }
  };

  /** The outline of the object `named` in the first slide of the file a save writes. */
  async function savedOutline(page: Page, named: string): Promise<string> {
    const file = await saveSoon(page);
    const xml = unzip(await readDownload(file)).get("ppt/slides/slide1.xml")!.toString();
    const at = xml.indexOf(`name="${named}"`);
    assert.ok(at > 0, named);
    return xml.slice(at).split(/<\/p:(?:sp|cxnSp)>/)[0]!.match(/<a:ln(?: [^>]*?)?(?:\/>|>[^]*?<\/a:ln>)/)?.[0] ?? "";
  }
  const pickShape = async (page: Page, i: number) => {
    await page.locator(SCENE.list).nth(i).click();
    await page.locator(`#shara2e7ShapeList li:nth-child(${i + 1}) button[aria-pressed="true"]`).waitFor();
  };
  const inLanguage = async (page: Page, lang: "ar" | "en") => {
    await page.evaluate(() => document.documentElement.lang) === lang
      || await page.locator(`#langToggle[data-lang="${lang}"]`).click();
    await page.locator(`html[lang="${lang}"]`).waitFor();
    return JSON.parse(readFileSync(`crates/maktab-web/locales/${lang}.json`, "utf8")) as Record<string, string>;
  };
  const typeWidth = async (page: Page, text: string) => {
    await page.locator("#shapeLineWidth").click();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type(text);
    await page.keyboard.press("Enter");
  };
  const paintOutline = async (page: Page, color: string) => {
    await page.locator("#shapeOutline").fill(color);
    await page.locator("#shapeOutline").dispatchEvent("change");
  };

  test(name + " a new width or a new color of an outline keeps everything else of it in the saved file, in both languages", async t => {
    const { page, errors } = await openNotes(t, fillsPptx);
    for (const [lang, typed] of [["ar", "٤٫٥"], ["en", "4.5"]] as const) {
      const say = await inLanguage(page, lang);
      assert.equal(await page.locator("#shapeLineWidthLabel").innerText(), say.shapeLineWidth);
      // [which, its name in the file, its width as shown and as saved]
      for (const [i, named, shown, width] of [[4, "None", "0.25", "3175"], [3, "Plain", "3", "38100"]] as const) {
        await pickShape(page, i);
        await shows(page, "shapeLineWidth", shown);
        const was = await savedOutline(page, named);
        assert.ok(was.includes(`w="${width}"`) && was.includes('schemeClr val="accent1"') && was.includes("prstDash"), was);
        for (const [change, id, before, after, wanted] of [
          [() => typeWidth(page, typed), "shapeLineWidth", shown, "4.5", was.replace(`w="${width}"`, 'w="57150"')],
          [() => paintOutline(page, "#c80028"), "shapeOutline", "#2563eb", "#c80028",
            was.replace('schemeClr val="accent1"', 'srgbClr val="C80028"')],
        ] as const) {
          assert.notEqual(wanted, was);
          await shows(page, id, before);
          const rev = await deckRev(page);
          await change();
          await isRev(page, rev + 1);
          await shows(page, id, after);
          assert.equal(await savedOutline(page, named), wanted);
          await page.locator("#shara2e7Undo:enabled").click();
          await isRev(page, rev + 2);
          await shows(page, id, before);
          assert.equal(await savedOutline(page, named), was);
          await page.locator("#shara2e7Redo:enabled").click();
          await isRev(page, rev + 3);
          await shows(page, id, after);
          assert.equal(await savedOutline(page, named), wanted);
          await page.locator("#shara2e7Undo:enabled").click();
          await isRev(page, rev + 4);
          await shows(page, id, before);
        }
      }
      // A width that means nothing is refused in words.
      const rev = await deckRev(page);
      await typeWidth(page, "0");
      const words = say.shapeLineWidthWrong!.replace("{from}", "0.1").replace("{to}", "64");
      await page.getByText(words).first().waitFor({ state: "attached" });
      await shows(page, "shapeLineWidth", "3");
      assert.equal(await deckRev(page), rev);
    }
    assert.deepEqual(errors, []);
  });

  test(name + " a new width or color of an outline of the style or the layout, or of a connector, is written alone, in both languages", async t => {
    const { page, errors } = await openNotes(t, outlinesPptx);
    const red = '<a:solidFill><a:srgbClr val="C80028"/></a:solidFill>';
    for (const lang of ["ar", "en"] as const) {
      const say = await inLanguage(page, lang);
      // [which, its name in the file, its width and its color as shown]
      for (const [i, named, width, color] of [
        [0, "Styled", "2", "#f97316"], [1, "Placeholder", "3", "#f97316"], [2, "Grouped", "2", "#f97316"],
        [4, "Straight Connector 6", "2.25", "#2563eb"], [6, "Straight Connector 8", "0.75", "#2563eb"],
      ] as const) {
        await pickShape(page, i);
        await shows(page, "shapeLineWidth", width);
        await shows(page, "shapeOutline", color);
        const connector = i === 4 || i === 6;
        assert.equal(await page.locator("#shapeOutlineLabel").innerText(), connector ? say.shapeLine : say.shapeOutline);
        // A connector has a line, and no fill or letters.
        for (const id of ["shapeFill", "shapeTextColor", "shapeFont", "shapeArabicFont", "shapeSize", "shapeBold", "shapeSizeLarger", "shapeAlignLeft"]) {
          assert.equal(await page.locator("#" + id).isDisabled(), connector, `${named}: ${id}`);
        }
        if (connector) {
          const none = page.locator("#shapeNoOutline");
          assert.equal(await none.getAttribute("aria-label"), say.shapeNoLine);
          assert.equal(await page.locator("#shapeLookNote").innerText(), say.slideNoteConnector);
          const rev = await deckRev(page);
          await none.click();
          await isRev(page, rev + 1);
          assert.match(await savedOutline(page, named), /noFill/);
          await pickShape(page, i);
          await page.locator("#shara2e7Undo:enabled").click();
          await isRev(page, rev + 2);
        }
        const was = await savedOutline(page, named);
        const [wide, painted] = i === 4
          ? [was.replace('w="28575"', 'w="57150"'), was.replace('schemeClr val="accent1"', 'srgbClr val="C80028"')]
          : i === 6
            ? [was.replace("<a:ln>", '<a:ln w="57150">'), was.replace("<a:ln>", "<a:ln>" + red)]
            : ['<a:ln w="57150"/>', `<a:ln>${red}</a:ln>`];
        for (const [change, id, before, after, wanted] of [
          [() => typeWidth(page, "4.5"), "shapeLineWidth", width, "4.5", wide],
          [() => paintOutline(page, "#c80028"), "shapeOutline", color, "#c80028", painted],
        ] as const) {
          assert.notEqual(wanted, was);
          const rev = await deckRev(page);
          await change();
          await isRev(page, rev + 1);
          await shows(page, id, after);
          assert.equal(await savedOutline(page, named), wanted, named);
          await page.locator("#shara2e7Undo:enabled").click();
          await isRev(page, rev + 2);
          await shows(page, id, before);
          assert.equal(await savedOutline(page, named), was, named);
        }
      }
    }
    assert.deepEqual(errors, []);
  });

  test(name + " the size and the place of a shape are short, named and in order, and a shape without text has a name, in both languages", async t => {
    const { page, errors } = await openNotes(t, outlinesPptx);
    const plain = (text: string) => text.replace(/[\u2066-\u2069]/g, "").replace(/\u00a0/g, " ");
    // Where each of `parts` is in the element, and on how many lines.
    const places = (selector: string, parts: string[]) => page.locator(selector).evaluate((el, parts) => {
      const text = el.firstChild as Text;
      let from = 0;
      return parts.map(part => {
        const at = text.data.indexOf(part, from);
        if (at < 0) throw new Error(`${part} is not in ${text.data}`);
        from = at + part.length;
        const range = document.createRange();
        range.setStart(text, at);
        range.setEnd(text, from);
        const boxes = [...range.getClientRects()].filter(box => box.width > 0);
        const top = Math.min(...boxes.map(box => box.top));
        return { x: Math.min(...boxes.map(box => box.left)), lines: boxes.filter(box => box.top > top + 8).length + 1 };
      });
    }, parts);
    for (const [lang, names, words] of [
      ["ar", ["مستطيل 260 × 150", "مستطيل 260 × 150.3", "مستطيل مستدير الزوايا", "شكل بيضاوي", "Straight Connector 6", "Own", "Straight Connector 8"],
        ["العرض", "الارتفاع", "الزاوية"]],
      ["en", ["Rectangle 260 × 150", "Rectangle 260 × 150.3", "Rounded rectangle", "Ellipse", "Straight Connector 6", "Own", "Straight Connector 8"],
        ["Width", "Height", "Angle"]],
    ] as const) {
      await inLanguage(page, lang);
      await page.locator("#shara2e7ShapeList").getByText(names[2], { exact: true }).waitFor();
      assert.deepEqual((await page.locator("#shara2e7ShapeList bdi").allTextContents()).map(plain), names);
      await pickShape(page, 1);
      const [width, height, angle] = words;
      await page.waitForFunction(
        want => document.getElementById("slideSelection")?.textContent?.replace(/[\u2066-\u2069]/g, "").replace(/\u00a0/g, " ") === want,
        `${width} 260 · ${height} 150.3\nX 360 · Y 60\n${angle} 0°`);
      // The width stands left of the height in the list, in both directions of the page.
      const [w, h] = await places("#shara2e7ShapeList li:nth-child(2) bdi", ["260", "150.3"]);
      assert.ok(w!.x < h!.x, `${lang}: ${w!.x} ${h!.x}`);
      // A name and its value are on one line, and the name comes first in its direction.
      const info = await page.locator("#slideSelection").evaluate(el => el.textContent!.match(/\u2068[^]*?\u2069\u2069/g)!);
      assert.equal(info.length, 5);
      for (const [n, at] of (await places("#slideSelection", info)).entries()) assert.equal(at.lines, 1, info[n]);
      const [label, value] = await places("#slideSelection", [width, "260"]);
      assert.ok(lang === "ar" ? label!.x > value!.x : label!.x < value!.x, `${lang}: ${label!.x} ${value!.x}`);
      const [x, at] = await places("#slideSelection", ["X", "360"]);
      assert.ok(x!.x < at!.x, `${lang}: ${x!.x} ${at!.x}`);
    }
    assert.deepEqual(errors, []);
  });

  test(name + " looking through the fonts with the keys is one choice, and the font of the theme can come back", async t => {
    const { page, errors } = await openNotes(t, boldPptx);
    const was = await deckRev(page);
    // Enter takes the font the keys stopped at, and so does leaving the list.
    for (const [i, id, theme, key, leave] of [
      [0, "shapeFont", "DejaVu Sans", "ArrowUp", () => page.keyboard.press("Enter")],
      [1, "shapeArabicFont", "Amiri", "ArrowDown", () => page.locator("#shapeSize").focus()],
    ] as const) {
      await shows(page, id, theme);
      const font = page.locator("#" + id);
      await font.focus();
      for (let n = 0; n < 3; n += 1) await page.keyboard.press(key);
      const chosen = await font.inputValue();
      assert.ok(chosen !== "" && chosen !== theme, `${id}: ${chosen}`);
      await leave();
      await isRev(page, was + i * 3 + 1);
      await shows(page, id, chosen);
      await page.locator("#shara2e7Undo:enabled").click();
      await isRev(page, was + i * 3 + 2);
      await shows(page, id, theme);
      await page.locator("#shara2e7Redo:enabled").click();
      await isRev(page, was + i * 3 + 3);
      await shows(page, id, chosen);
    }
    // Escape leaves the font as it is.
    const kept = await page.locator("#shapeFont").inputValue();
    await page.locator("#shapeFont").focus();
    await page.keyboard.press("ArrowUp");
    await page.keyboard.press("Escape");
    await shows(page, "shapeFont", kept);
    await page.locator("#shapeFont").selectOption("");
    await isRev(page, was + 7);
    await shows(page, "shapeFont", "");
    assert.deepEqual(errors, []);
  });

  test(name + " Ctrl+S saves a size that is typed and a font the keys stopped at, before they are left", async t => {
    const { page, errors, load } = await openNotes(t, boldPptx);
    const save = async (field: string) => {
      const [file] = await Promise.all([page.waitForEvent("download"), page.keyboard.press("ControlOrMeta+s")]);
      assert.equal(await page.evaluate(() => document.activeElement?.id), field, "the control was not left");
      const saved = await readDownload(file);
      return { saved, xml: unzip(saved).get("ppt/slides/slide1.xml")!.toString() };
    };
    // In a file nothing was changed in, which would be saved as it was opened.
    await page.locator("#shapeSize").click();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("44");
    const size = await save("shapeSize");
    assert.match(size.xml, /sz="4400"/);
    // And in one that was changed before.
    const font = page.locator("#shapeFont");
    await font.focus();
    await page.keyboard.press("ArrowUp");
    const chosen = await font.inputValue();
    assert.ok(chosen !== "" && chosen !== "DejaVu Sans", chosen);
    const { saved, xml } = await save("shapeFont");
    assert.ok(xml.includes(`<a:latin typeface="${chosen}"`), chosen);
    await closeDoc(page);
    await load(saved);
    await shows(page, "shapeSize", "44");
    await shows(page, "shapeFont", chosen);
    assert.deepEqual(errors, []);
  });

  test(name + " on a Mac, where an arrow opens the list of fonts, the font chosen there applies at once", async t => {
    const { page, errors } = await openNotes(t, boldPptx);
    await page.evaluate(() => Object.defineProperty(navigator, "platform", { configurable: true, get: () => "MacIntel" }));
    const was = await deckRev(page);
    const font = page.locator("#shapeFont");
    await shows(page, "shapeFont", "DejaVu Sans");
    await font.focus();
    // The list takes the keys while it is open. The page sees the arrow, and then the choice.
    await font.dispatchEvent("keydown", { key: "ArrowDown", code: "ArrowDown", bubbles: true });
    await font.selectOption("Georgia");
    await isRev(page, was + 1);
    assert.equal(await page.evaluate(() => document.activeElement?.id), "shapeFont");
    await shows(page, "shapeFont", "Georgia");
    assert.deepEqual(errors, []);
  });

  test(name + " a slide with twenty large photos stays editable, and its worker is not started again", async t => {
    const { page, errors, load } = await openNotes(t, fittedPptx);
    const log: string[] = [];
    page.on("console", msg => log.push(msg.text()));
    await closeDoc(page);
    // How long the worker takes for each question about a slide: its number is in the envelope.
    await page.evaluate(() => {
      const post = Worker.prototype.postMessage as (...args: unknown[]) => void;
      const state = window as unknown as { __details: number[] };
      state.__details = [];
      const known = new WeakMap<Worker, Map<number, number>>();
      Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
        let asked = known.get(this);
        if (!asked) {
          const mine = asked = new Map<number, number>();
          known.set(this, mine);
          this.addEventListener("message", ev => {
            const header = (ev.data as { header?: unknown } | null)?.header;
            if (!(header instanceof ArrayBuffer) || header.byteLength < 34) return;
            const number = new DataView(header).getUint32(22, true);
            const start = mine.get(number);
            if (start === undefined) return;
            mine.delete(number);
            state.__details.push(Math.round(performance.now() - start));
          });
        }
        const header = (args[0] as { header?: unknown } | undefined)?.header;
        if (header instanceof ArrayBuffer && header.byteLength === 44) {
          const view = new DataView(header);
          if (view.getUint8(34) === 40 && view.getUint8(35) === 5) asked.set(view.getUint32(22, true), performance.now());
        }
        post.apply(this, args);
      } as typeof Worker.prototype.postMessage;
    });
    await load(photosPptx(20));
    assert.equal(await page.locator(SCENE.list).count(), 20);
    const { shapeFillPicture, shapeFillOther } = JSON.parse(readFileSync("crates/maktab-web/locales/en.json", "utf8"));
    const said = () => page.locator("#shapeFillState").innerText();
    await page.waitForFunction(want => document.getElementById("shapeFillState")?.innerText === want, shapeFillPicture);
    const seen: string[] = [];
    // Each edit asks for the slide again, and more of the photos are told by then.
    for (let n = 0; n < 6; n += 1) {
      const was = await deckRev(page);
      await page.locator("#shapeBold").click();
      await isRev(page, was + 1);
      await pressed(page, "shapeBold", n % 2 ? "false" : "true");
    }
    await page.waitForFunction(() => (window as unknown as { __details: number[] }).__details.length >= 7);
    for (let n = 0; n < 20; n += 1) {
      await page.locator(SCENE.list).nth(n).click();
      await page.locator(`#shara2e7ShapeList li:nth-child(${n + 1}) button[aria-pressed="true"]`).waitFor();
      seen.push(await said());
    }
    const times = await page.evaluate(() => (window as unknown as { __details: number[] }).__details);
    console.log(`${name}: 20 photos of 3000 by 2000, ms for each question about the slide: ${times.join(", ")}`);
    assert.ok(seen.every(words => words === shapeFillPicture), seen.map(words => words === shapeFillOther ? "other" : words).join("; "));
    assert.deepEqual(log.filter(line => line.includes("worker.trap")), []);
    assert.deepEqual(errors, []);
  });

  test(name + " Ctrl+B, I and U change the shape while its text is typed or composed, and never reach the browser", async t => {
    const { page, errors } = await openNotes(t, boldPptx);
    await page.evaluate(() => {
      const seen = Object.assign(window as unknown as { __left: string[] }, { __left: [] }).__left;
      window.addEventListener("keydown", ev => {
        if (ev.ctrlKey && /^Key[BIU]$/.test(ev.code) && !ev.defaultPrevented) seen.push(ev.code);
      });
    });
    const text = await openText(page);
    await page.keyboard.press("ControlOrMeta+End");
    await page.keyboard.type(" one");
    for (const [key, id] of [["b", "shapeBold"], ["i", "shapeItalic"], ["u", "shapeUnderline"]] as const) {
      await page.keyboard.press("Control+" + key);
      await pressed(page, id, "true");
      assert.ok(await text.evaluate(el => el === document.activeElement), "the caret stays in the text");
    }
    await page.keyboard.type(" two");

    // In the middle of a word of an input method. The key comes with it, as in Firefox.
    const compose = (kind: string, word: string) => text.evaluate((el, [kind, word]) => {
      const area = el as HTMLTextAreaElement;
      if (kind === "input") {
        area.value += word;
        area.dispatchEvent(new InputEvent("input", { bubbles: true, isComposing: true }));
      } else area.dispatchEvent(new CompositionEvent(kind!, { bubbles: true, data: word }));
    }, [kind, word]);
    await compose("compositionstart", "");
    await compose("input", " كلمة");
    const own = await text.evaluate(el => !el.dispatchEvent(new KeyboardEvent("keydown", {
      key: "b", code: "KeyB", ctrlKey: true, isComposing: true, bubbles: true, cancelable: true,
    })));
    assert.ok(own, "the browser does not get the key");
    await pressed(page, "shapeBold", "false");
    assert.equal(await text.inputValue(), "Contract one two كلمة", "the word is still there");
    await compose("compositionend", " كلمة");
    await page.keyboard.press("Escape");
    await page.locator(SCENE.list).first().getByText("Contract one two كلمة").waitFor();
    await pressed(page, "shapeBold", "false");
    await pressed(page, "shapeItalic", "true");
    assert.deepEqual(await page.evaluate(() => (window as unknown as { __left: string[] }).__left), []);

    // The object can be moved right after, and the move is an undo step of its own.
    const x = await num(page, SCENE.box, "data-shape-x");
    await dragBy(page, SCENE.box, 60, 20);
    await page.waitForFunction(([box, x]) =>
      Number(document.querySelector(box as string)?.getAttribute("data-shape-x")) > (x as number) + 10, [SCENE.box, x] as const);
    await page.locator("#shara2e7Undo:enabled").click();
    await waitNum(page, SCENE.box, "data-shape-x", x);
    await page.locator(SCENE.list).first().getByText("Contract one two كلمة").waitFor();
    await pressed(page, "shapeItalic", "true");
    assert.deepEqual(errors, []);
  });

  test(name + " a size typed while the worker breaks never goes to another object, and the controls work after it", async t => {
    const { page, errors } = await openNotes(t, boldPptx);
    const later = (was: number) => page.waitForFunction(
      was => Number(document.querySelector("#shara2e7Editor")?.getAttribute("data-deck-rev")) > was, was);
    const start = await deckRev(page);
    await holdWorker(page);
    // An edit is on its way, and a value is begun.
    await page.locator("#shapeItalic").click();
    await page.locator("#shapeSize").click();
    await page.keyboard.press("Control+a");
    await page.keyboard.type("44");
    const lost = await page.evaluate(() => (window as unknown as { __break: () => number }).__break());
    assert.ok(lost > 0, "an edit was on its way");
    // Only typed text goes on by itself. Another edit waits until the user says so.
    await page.locator("#engineRecover").waitFor();
    assert.equal(await deckRev(page), start);
    await page.locator(SCENE.list).nth(1).click();
    await page.locator('#shara2e7ShapeList li:nth-child(2) button[aria-pressed="true"]').waitFor();
    await shows(page, "shapeSize", "32");
    await page.locator("#engineRecover").click();
    await later(start).catch(async error => {
      const status = await page.locator("#enginePanel").getAttribute("data-engine-status");
      const there = await page.locator("#engineRecover").isVisible();
      throw new Error(`${error.message}; the engine is ${status}, Recover edits is ${there ? "still there" : "gone"}`, { cause: error });
    });
    await pressed(page, "shapeItalic", "false");
    await shows(page, "shapeSize", "32");
    await page.locator("#shapeSizeLarger:enabled").click();
    await shows(page, "shapeSize", "34");
    assert.equal(await page.locator("[data-begun]").count(), 0);
    // The edit went to the shape it was made for, and the first shape has its own size or 44.
    await page.locator(SCENE.list).nth(0).click();
    await pressed(page, "shapeItalic", "true");
    assert.ok(["32", "44"].includes(await page.locator("#shapeSize").inputValue()));
    const rev = await deckRev(page);
    await page.locator("#shapeUnderline").click();
    await later(rev);
    await pressed(page, "shapeUnderline", "true");
    assert.deepEqual(errors, []);
  });

  test(name + " Recover edits stays under the pointer while the worker gets ready", async t => {
    // An opened document is started again by itself twice (MAX_AUTO_RESTARTS), and the third
    // time it stops and asks. So no document here breaks more often than that.
    for (const [lang, documents] of [["en", [[1280, 700], [320]]], ["ar", [[900, 390], [320]]]] as const) {
      const words = JSON.parse(readFileSync(`crates/maktab-web/locales/${lang}.json`, "utf8")) as Record<string, string>;
      for (const widths of documents) {
        const { page, errors } = await openNotes(t, boldPptx);
        if (lang === "ar") await page.locator('#langToggle[data-lang="ar"]').click();
        await page.locator(`html[lang="${lang}"]`).waitFor();
        for (const [nth, width] of widths.entries()) {
          await page.setViewportSize({ width: 1280, height: 720 });
          const start = await deckRev(page);
          await holdWorker(page);
          await page.locator("#shapeItalic").click();
          await page.setViewportSize({ width, height: 720 });
          const { go } = await breakWorker(page);
          await page.locator("#engineStatus").getByText(words.engineRecovering!, { exact: true }).waitFor();
          await pressRecoverWhileItGetsReady(page, go, words.engineReady!);
          await isRev(page, start + 1);
          // Each press turns italic over, and a document opens without it.
          await pressed(page, "shapeItalic", nth % 2 === 0 ? "true" : "false");
        }
        assert.deepEqual(errors, []);
      }
    }
  });

  test(name + " Recover edits keeps its place when the worker fails a second time", async t => {
    for (const width of [1280, 390]) {
      const { page, errors } = await openNotes(t, boldPptx);
      await holdWorker(page);
      await page.locator("#shapeItalic").click();
      await page.setViewportSize({ width, height: 720 });
      const { fail } = await breakWorker(page);
      const where = await recoveryButtons(page);
      assert.ok(where.recover && where.discard, "both buttons are there");
      await fail();
      await page.locator('#enginePanel[data-engine-status="stopped"]').waitFor();
      await page.locator("#engineRetry").waitFor();
      assert.deepEqual(await recoveryButtons(page), { ...where, discard: null }, "at " + width);
      assert.deepEqual(errors, []);
    }
  });

  test(name + " italic letters lean to the right on the slide, regular and bold", async t => {
    const { page, errors } = await openNotes(t, boldPptx);
    await inkOfFour(page, SCENE.list, SCENE.box);
    for (const box of [0, 1]) {
      await page.locator(SCENE.list).nth(box).click();
      await page.locator(`#shara2e7ShapeList li:nth-child(${box + 1}) button[aria-pressed="true"]`).waitFor();
      const before = await lean(page);
      await page.locator("#shapeItalic").click();
      let after = before;
      for (let tries = 0; tries < 50 && after.lean === before.lean; tries += 1) {
        await page.waitForTimeout(100);
        after = await lean(page);
      }
      assert.ok(after.lean > before.lean + 1, `${box}: ${JSON.stringify({ before, after })}`);
      // The same letters, as heavy as before.
      assert.ok(Math.abs(after.ink - before.ink) < before.ink * 0.15, `${box}: ${JSON.stringify({ before, after })}`);
    }
    assert.deepEqual(errors, []);
  });

  test(name + " the next slide is always shown to the presenter, or said to be loading", async t => {
    const { page, errors } = await openNotes(t);
    const release = await holdWorker(page);
    await page.locator("#shara2e7PresentBtn").click();
    await page.locator("#presenterConsole").waitFor();
    const next = page.locator("#presenterNextCanvas");
    const loading = page.locator("#presenterNextLoading");
    await loading.waitFor();
    assert.match((await loading.textContent())!, /Loading/);
    assert.ok(await next.isHidden(), "no picture of another slide");
    assert.ok(await release() > 0);
    await nextSlideIsShown(page);
    assert.ok(await loading.isHidden());
    const first = await next.getAttribute("data-slide");
    // Forth and back, faster than slides are drawn.
    for (let i = 0; i < 4; i += 1) {
      await page.keyboard.press("PageDown");
      await page.keyboard.press("PageUp");
    }
    await nextSlideIsShown(page);
    assert.equal(await next.getAttribute("data-slide"), first);
    // After the last slide there is none.
    await page.keyboard.press("End");
    await page.locator("#presenterEndOfShow").waitFor();
    assert.ok(await next.isHidden() && await loading.isHidden());
    await page.keyboard.press("Home");
    await nextSlideIsShown(page);
    assert.deepEqual(errors, []);
  });
}
