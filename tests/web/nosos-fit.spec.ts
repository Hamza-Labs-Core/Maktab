/**
 * A document on a phone: the page is fitted to the screen, two fingers or a button make it
 * larger, and every tap is on its letter at every size. In all three engines.
 *
 * A file of its own next to nosos-typing.spec.ts, so that each has its time.
 */

import assert from "node:assert/strict";
import { test, type TestContext } from "node:test";
import { type Browser, chromium, firefox, type Page, webkit } from "playwright";
import {
  caretBox, closeDocument, documentXml, docx, drive, fingers, locales, nodeIs, open, openFile, overlay, paragraph, rev, rich, save, select, selection,
  serve, setLang, still,
} from "./nosos-kit.ts";
import { holdWorker } from "./scene-kit.ts";

async function key(page: Page, name: string) {
  await page.keyboard.press(name);
  await page.locator('#caretOverlay[aria-busy="false"]').waitFor();
}

/** Nothing sticks out of the view, so that no browser can push the page sideways. */
async function contained(page: Page, what: string) {
  const [room, width, out] = await page.locator("#pdfViewport").evaluate(stage => {
    const { left, right } = stage.getBoundingClientRect();
    const out = [...stage.querySelectorAll("*")].map(el => [el.id || el.getAttribute("class"), el.getBoundingClientRect()] as const)
      .filter(([, box]) => box.width > 0 && (box.left < left - 1 || box.right > right + 1))
      .map(([name, box]) => `${name} from ${box.left} to ${box.right} of ${left} to ${right}`);
    return [stage.clientWidth, stage.scrollWidth, out] as const;
  });
  assert.ok(width <= room, `${what}, nothing to move sideways: ${width} in ${room}, ${out.join("; ")}`);
}

/** Wait for a caret after a tap, or say what of it is missing. */
async function tapped(page: Page) {
  await page.locator('#caretOverlay:focus[aria-busy="false"][data-block]').waitFor().catch(async error => {
    const state = await page.evaluate(() => {
      const el = document.querySelector("#caretOverlay")!;
      return { focus: document.activeElement?.id, busy: el.getAttribute("aria-busy"), block: el.getAttribute("data-block"),
        engine: document.querySelector("#enginePanel")?.getAttribute("data-engine-status"),
        picture: document.querySelector<HTMLElement>("#engineCanvas")?.style.transform,
        told: (window as unknown as { told?: string[] }).told?.slice(-12) };
    });
    throw new Error("no caret after a tap: " + JSON.stringify(state), { cause: error });
  });
}

const block = async (page: Page) => Number(await overlay(page).getAttribute("data-block"));

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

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
      await contained(page, "fitted");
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
      await contained(page, "larger");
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
        await contained(page, "larger, " + end);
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
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page } = await open(browser, origin);
    await openFile(page, "page.docx", docx(paragraph("First")));
    await rich(page, { rev: "0" });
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

  /** A document on a phone, and what its fingers do in one go. */
  const phone = async (t: TestContext, body: string, options: Parameters<Browser["newContext"]>[0] = {}, before?: (page: Page) => Promise<unknown>) => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const context = await browser.newContext({
      locale: "en-US", viewport: { width: 390, height: 780 }, deviceScaleFactor: 2, reducedMotion: "reduce", hasTouch: true, ...options,
    });
    const page = await context.newPage();
    await page.goto(origin);
    await page.locator("#btnOpenMain").waitFor();
    await fingers(page);
    await before?.(page);
    await openFile(page, "phone.docx", docx(body));
    await rich(page, { rev: "0" });
    await still(page);
    const stage = page.locator("#pdfViewport");
    await stage.and(page.locator('[data-fits="fitted"]')).waitFor();
    // What the browser tells of a finger, and of what. A failed tap reports it.
    await page.evaluate(() => {
      const told: string[] = [];
      (window as unknown as { told: string[] }).told = told;
      for (const kind of ["pointerdown", "pointerup", "pointercancel", "mousedown", "focusin"]) {
        window.addEventListener(kind, ev => told.push(`${kind} of ${(ev.target as Element).id} at ${Math.round(ev.timeStamp)}`), true);
      }
    });
    const finger = (...steps: ["down" | "move" | "up", number, number, number][]) =>
      page.locator("#engineCanvas").evaluate((canvas, steps) => {
        for (const [kind, id, x, y] of steps) {
          canvas.dispatchEvent(new PointerEvent("pointer" + kind, {
            pointerId: id, pointerType: "touch", isPrimary: id === 7, bubbles: true, clientX: x, clientY: y,
          }));
        }
      }, steps);
    const zoom = async () => Number(await stage.getAttribute("data-zoom"));
    const scroll = async () => Number(await page.locator("#enginePanel").getAttribute("data-engine-scroll"));
    return { page, stage, finger, zoom, scroll, seen: (await stage.boundingBox())! };
  };

  // The text decides, not the language of the page.
  for (const lang of ["en", "ar"]) {
    test(`${name} ${lang} the button enlarges around the caret, or where the lines in view begin`, async t => {
      const lines = (text: string, rtl: boolean, count: number) => paragraph(text.repeat(30), rtl).repeat(count);
      const { page, stage, finger, zoom, scroll, seen } = await phone(t,
        lines("many words stand here ", false, 30) + lines("كلمات كثيرة تقف هنا ", true, 60), {}, page => setLang(page, lang));
      const button = page.locator("#richZoom");
      const left = async () => Number(await stage.getAttribute("data-left"));
      const [x, y] = [seen.x + seen.width / 2, seen.y + 300];
      const press = async (state: string) => {
        await button.click();
        await page.locator(`#pdfViewport[data-fits="${state}"]`).waitFor();
        await still(page);
      };
      const fitted = await zoom();
      const lefts: number[] = [];
      for (const dir of ["ltr", "rtl"]) {
        // First there is no caret at all, and then one far above the view.
        const by = dir === "ltr" ? 60 : 5500 * fitted;
        await finger(["down", 7, x, y], ["move", 7, x, y - 20], ["move", 7, x, y - by], ["up", 7, x, y - by]);
        await still(page);
        const top = await scroll();
        assert.ok(Math.abs(top - (dir === "ltr" ? by / fitted : 5560 + 60 / fitted)) < 700, `${dir}: ${top}`);
        await press("zoomed");
        assert.equal(await zoom(), 1);
        assert.equal(await scroll(), top, dir + ": the top line stays");
        const at = await left();
        lefts.push(at);
        await page.touchscreen.tap(x, y);
        await page.locator(`#caretOverlay:focus[dir="${dir}"]`).waitFor();
        await still(page);
        await key(page, "Home");
        await still(page);
        assert.equal(await left(), at, dir + ": the start of the line was in view");
        const start = await caretBox(page);
        const room = dir === "ltr" ? start.x - seen.x : seen.x + seen.width - start.x - start.width;
        assert.ok(room > 0 && room < 16, `${dir}: ${room} beside the line`);

        await press("fitted");
        await page.touchscreen.tap(x - 50, y + 70);
        await still(page);
        const before = await caretBox(page);
        await press("zoomed");
        const after = await caretBox(page);
        const middle = (box: typeof after) => [box.x + box.width / 2, box.y + box.height / 2];
        const [was, is] = [middle(before), middle(after)];
        assert.ok(Math.abs(was[0] - is[0]) < 3 && Math.abs(was[1] - is[1]) < 3, `${dir}: the caret went from ${was} to ${is}`);
        await press("fitted");
      }
      assert.ok(lefts[1] - lefts[0] > 100, String(lefts));
    });
  }

  test(`${name} larger and back ends where it began, and does not go to a caret far away`, async t => {
    const { page, stage, finger, scroll, zoom, seen } = await phone(t, paragraph("many words stand here ".repeat(30)).repeat(60));
    const press = async (state: string) => {
      await page.locator("#richZoom").click();
      await stage.and(page.locator(`[data-fits="${state}"]`)).waitFor();
      await still(page);
    };
    const glide = async (by: number) => {
      const [x, y] = [seen.x + seen.width / 2, seen.y + 300];
      await finger(["down", 7, x, y], ["move", 7, x, y - 20], ["move", 7, x, y - by], ["up", 7, x, y - by]);
      await still(page);
    };
    await glide(300);
    await page.touchscreen.tap(seen.x + seen.width - 60, seen.y + 350);
    await tapped(page);
    await still(page);
    const [top, was] = [await scroll(), await caretBox(page)];
    assert.ok(top > 200, String(top));
    for (const time of [1, 2, 3]) {
      await press("zoomed");
      await press("fitted");
      const is = await caretBox(page);
      assert.ok(Math.abs(await scroll() - top) <= 2, `${time}: from ${top} to ${await scroll()}`);
      assert.ok(Math.abs(is.x - was.x) < 2 && Math.abs(is.y - was.y) < 2, `${time}: from ${was.x}, ${was.y} to ${is.x}, ${is.y}`);
    }

    // The caret stays pages above.
    await glide(3000 * await zoom());
    const far = await scroll();
    assert.ok(far > top + 2000, `${top}, ${far}`);
    await press("zoomed");
    assert.equal(await scroll(), far, "larger");
    await press("fitted");
    assert.equal(await scroll(), far, "and fitted again");
    // A key goes back to it.
    await key(page, "ArrowRight");
    await still(page);
    assert.ok(await scroll() < top + 1000, String(await scroll()));
  });

  test(`${name} a narrow page beside a wide one gets larger where its own lines begin`, async t => {
    const lines = (text: string, rtl: boolean) => paragraph(text.repeat(30), rtl).repeat(12);
    const { page, stage, seen } = await phone(t, lines("كلمات كثيرة تقف هنا ", true) +
      '<w:p><w:pPr><w:sectPr><w:pgSz w:w="11906" w:h="16838"/></w:sectPr></w:pPr></w:p>' +
      lines("many words stand here ", false) +
      '<w:sectPr><w:pgSz w:w="24480" w:h="15840" w:orient="landscape"/></w:sectPr>');
    await page.locator("#richZoom").click();
    await stage.and(page.locator('[data-fits="zoomed"]')).waitFor();
    await still(page);
    const left = await stage.getAttribute("data-left");
    await page.touchscreen.tap(seen.x + seen.width / 2, seen.y + 300);
    await tapped(page);
    await key(page, "Home");
    await still(page);
    assert.equal(await stage.getAttribute("data-left"), left, "the start of the line was in view");
    const start = await caretBox(page);
    const room = seen.x + seen.width - start.x - start.width;
    assert.ok(room > 0 && room < 16, `${room} beside the line`);
  });

  test(`${name} a tap after the button wins, and the button works while the engine starts again`, async t => {
    // The engine is asked a third of the way down, and the tap goes below the middle. The
    // Arabic text ends between the two.
    const { page, stage, scroll, seen } = await phone(t,
      paragraph("كلمات كثيرة تقف هنا ".repeat(130), true) + paragraph("many words stand here ".repeat(300)));
    const button = page.locator("#richZoom");
    const [fitted, zoomed] = ["fitted", "zoomed"].map(state => stage.and(page.locator(`[data-fits="${state}"]`)));
    await button.click();
    await zoomed.waitFor();
    await still(page);
    const left = await stage.getAttribute("data-left");
    assert.ok(Number(left) > 200, `the side of Arabic text: ${left}`);
    await button.click();
    await fitted.waitFor();
    await still(page);

    // The question is lost with the engine. The first paragraph says where lines begin.
    await holdWorker(page);
    await button.click();
    await page.waitForTimeout(300);
    assert.equal(await fitted.count(), 1, "it waits for the engine");
    await page.evaluate(() => (window as unknown as { __break: () => number }).__break());
    await zoomed.waitFor();
    assert.equal(await stage.getAttribute("data-left"), left);
    await page.locator('#enginePanel[data-engine-generation="2"][data-engine-status="ready"]').waitFor();
    await still(page);
    await button.click();
    await fitted.waitFor();
    await still(page);

    // The end of an English line is out of view where such lines begin.
    const release = await holdWorker(page);
    await button.click();
    await page.touchscreen.tap(seen.x + seen.width - 14, seen.y + 400);
    await page.locator("#caretOverlay:focus").waitFor();
    assert.equal(await fitted.count(), 1, "it still waits");
    assert.ok(await release() > 1);
    await zoomed.waitFor();
    await tapped(page);
    await still(page);
    const caret = await caretBox(page);
    assert.ok(caret.x >= seen.x && caret.x + caret.width <= seen.x + seen.width && caret.y >= seen.y &&
      caret.y + caret.height <= seen.y + seen.height, `${JSON.stringify(caret)} in ${JSON.stringify(seen)}, ${await scroll()}`);
    assert.ok(Number(await stage.getAttribute("data-left")) > 200, "it went along with the tap");
  });

  for (const [paper, w, h] of [["Legal", 12240, 20160], ["A3", 16838, 23811]] as const) {
    test(`${name} a page of ${paper} is there at the largest size of a sharp phone`, async t => {
      const lines = paragraph("Many words stand on this page, from its one side to the other. ".repeat(3)).repeat(40);
      const { page, finger, zoom, seen } = await phone(t,
        `${lines}<w:sectPr><w:pgSz w:w="${w}" w:h="${h}"/></w:sectPr>`, { deviceScaleFactor: 3 });
      const [x, y] = [seen.x + seen.width / 2, seen.y + 200];
      await finger(["down", 7, x - 10, y], ["down", 8, x + 10, y], ["move", 7, x - 150, y], ["move", 8, x + 150, y],
        ["up", 8, x + 150, y], ["up", 7, x - 150, y]);
      await still(page);
      assert.equal(await zoom(), 3);
      const [behind, ink, ratio] = await page.locator("#engineCanvas").evaluate((canvas: HTMLCanvasElement) => {
        const { data } = canvas.getContext("2d")!.getImageData(0, 0, canvas.width, canvas.height);
        let [behind, ink] = [0, 0];
        for (let at = 0; at < data.length; at += 4) {
          behind += Number(data[at] === 229 && data[at + 1] === 231 && data[at + 2] === 235);
          ink += Number(data[at] < 96);
        }
        return [behind, ink, canvas.width / canvas.clientWidth];
      });
      assert.ok(ink > 100, `the text is there: ${ink}`);
      assert.ok(behind < 100, `and the page: ${behind}`);
      // As many pixels as the engine keeps for a page, and hardly fewer.
      const kept = (w / 15) * (h / 15) * (ratio * 3) ** 2 * 4 / 2 ** 20;
      assert.ok(Math.abs(kept - 32) < 1, `${kept} MiB`);
    });
  }

  test(`${name} the first picture that is asked for has the size of the fitted page`, async t => {
    const { page, stage } = await phone(t, paragraph("First"), {}, page => page.evaluate(() => {
      const asked: number[] = [];
      (window as unknown as { asked: number[] }).asked = asked;
      const post = Worker.prototype.postMessage as (...args: unknown[]) => void;
      Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
        const header = (args[0] as { header?: ArrayBuffer } | undefined)?.header;
        // A picture is 6. Its place comes first, and then its width.
        if (header && header.byteLength > 47) {
          const view = new DataView(header);
          if (view.getUint8(34) === 6) asked.push(view.getUint32(43, true));
        }
        return post.apply(this, args);
      } as typeof Worker.prototype.postMessage;
    }));
    const asked = await page.evaluate(() => (window as unknown as { asked: number[] }).asked);
    const width = await stage.evaluate(el => el.clientWidth);
    assert.ok(asked.length > 0);
    assert.deepEqual([...new Set(asked)], [width * 2]);
  });

  test(`${name} two fingers are the browser's while it is zoomed itself`, async t => {
    const { page, finger, zoom, seen } = await phone(t, paragraph("First"));
    const browserZoom = (scale: number) => page.evaluate(scale => {
      const view = window.visualViewport!;
      Object.defineProperty(view, "scale", { configurable: true, get: () => scale });
      view.dispatchEvent(new Event("resize"));
    }, scale);
    const action = () => page.locator("#engineCanvas").evaluate(el => getComputedStyle(el).touchAction);
    const [x, y] = [seen.x + 180, seen.y + 200];
    const pinch = () => finger(["down", 7, x - 40, y], ["down", 8, x + 40, y], ["move", 7, x - 80, y], ["move", 8, x + 80, y],
      ["up", 8, x + 80, y], ["up", 7, x - 80, y]);
    const opened = await zoom();
    await browserZoom(2);
    assert.equal(await action(), "pinch-zoom");
    await pinch();
    await still(page);
    assert.equal(await zoom(), opened);
    await browserZoom(1);
    assert.equal(await action(), "none");
    await pinch();
    await still(page);
    assert.ok(Math.abs(await zoom() / opened - 2) < 0.01);
  });

  test(`${name} the tab stop of the toolbar is a button that can be used`, async t => {
    const { page } = await phone(t, paragraph("First"));
    const stop = () => page.locator("#richToolbar button").evaluateAll(nodes =>
      nodes.filter(node => (node as HTMLElement).tabIndex === 0).map(node => node.id));
    assert.equal(await overlay(page).getAttribute("data-block"), null, "there is no caret yet");
    assert.deepEqual(await stop(), ["richZoom"]);
    await page.locator("#richZoom").focus();
    await page.keyboard.press("Enter");
    await page.locator('#pdfViewport[data-fits="zoomed"]').waitFor();
    assert.equal(await page.locator("#richZoom:focus").count(), 1);
    // Turned, the page has room and the button goes. The keyboard stays in the toolbar.
    await page.setViewportSize({ width: 1200, height: 780 });
    await page.locator("#richZoom").waitFor({ state: "hidden" });
    await page.locator("#richToolbar:focus").waitFor();
    assert.deepEqual(await stop(), ["richBold"]);
    await overlay(page).focus();
    await page.locator('#caretOverlay[data-block="0"]').waitFor();
    await page.locator("#richBold:not([disabled])").waitFor();
    assert.deepEqual(await stop(), ["richBold"]);
  });

  test(`${name} the tab stop of the toolbar comes through a composed word on a phone`, async t => {
    const { page, seen } = await phone(t, paragraph("First"));
    const stop = () => page.locator("#richToolbar button").evaluateAll(nodes =>
      nodes.filter(node => (node as HTMLElement).tabIndex === 0).map(node => node.id));
    await page.touchscreen.tap(seen.x + 60, seen.y + 60);
    await page.locator('#caretOverlay:focus[data-block="0"]').waitFor();
    await page.locator("#richItalic").click();
    await still(page);
    assert.deepEqual(await stop(), ["richItalic"]);
    await overlay(page).focus();
    await drive(page, [{ kind: "start" }, { kind: "input", value: "Firstab", composing: true }]);
    await page.locator("#richItalic[disabled]").waitFor({ state: "attached" });
    assert.deepEqual(await stop(), ["richItalic"]);
    await drive(page, [{ kind: "end" }]);
    await page.locator("#richItalic:not([disabled])").waitFor();
    await still(page);
    assert.deepEqual(await stop(), ["richItalic"]);
  });

  test(`${name} a quick finger lets a fitted page glide, and a tap lands where it stops`, async t => {
    const lines = Array.from({ length: 200 }, (_, index) => paragraph(`Line ${index}`)).join("");
    const { page, finger, zoom, scroll, seen } = await phone(t, lines, { reducedMotion: "no-preference" });
    const [x, y] = [seen.x + 60, seen.y + 300];
    await finger(["down", 7, x, y], ["move", 7, x, y - 40], ["move", 7, x, y - 100], ["up", 7, x, y - 100]);
    const finger100 = 100 / await zoom();
    await page.waitForFunction(least =>
      Number(document.querySelector("#enginePanel")!.getAttribute("data-engine-scroll")) > least, finger100 + 50);
    await still(page, 300);
    assert.ok(await scroll() > finger100 + 50);
    await page.touchscreen.tap(x, seen.y + 200);
    await tapped(page);
    await still(page);
    // In the nearest line, which a tap right on it finds again.
    const line = await block(page);
    const box = await caretBox(page);
    assert.ok(line > 5, `line ${line}`);
    await key(page, "ArrowUp");
    await still(page);
    assert.equal(await block(page), line - 1);
    await page.touchscreen.tap(box.x + box.width / 2, box.y + box.height / 2);
    await page.locator(`#caretOverlay[aria-busy="false"][data-block="${line}"]`).waitFor();
  });

  test(`${name} a tap brings the caret at every moment of a glide, also where the picture is not there yet`, async t => {
    const lines = Array.from({ length: 700 }, (_, index) => paragraph(`Line ${index}`)).join("");
    const { page, finger, seen } = await phone(t, lines, { reducedMotion: "no-preference" });
    const [x, y] = [seen.x + 60, seen.y + 300];
    let last = 0;
    const lands = async (what: string) => {
      await tapped(page);
      await page.waitForFunction(least => Number(document.querySelector("#caretOverlay")!.getAttribute("data-block")) > least, last)
        .catch(error => { throw new Error(`${what}: the caret stays in line ${last}`, { cause: error }); });
      await still(page);
      last = await block(page);
      const [start, end] = await selection(page);
      assert.equal(start, end, `${what}: a tap selects nothing`);
      const caret = await caretBox(page);
      assert.ok(caret.y >= seen.y && caret.y + caret.height <= seen.y + seen.height, `${what}: ${JSON.stringify(caret)}`);
      const told = await page.evaluate(() => (window as unknown as { told: string[] }).told);
      assert.equal(told.filter(text => text.startsWith("focusin of pdfViewport")).length, 0, `${what}: ${told.join(", ")}`);
    };
    // The engine is held, so the picture surely is out of view where the tap goes.
    for (const time of [1, 2]) {
      const release = await holdWorker(page);
      await finger(["down", 7, x, y], ["move", 7, x, y - 40], ["move", 7, x, y - 100], ["up", 7, x, y - 100]);
      await page.waitForFunction(([x, y]) => document.elementFromPoint(x, y)?.id === "pdfViewport", [x, seen.y + 200] as const);
      await page.touchscreen.tap(x, seen.y + 200);
      await release();
      await lands(`held, ${time}`);
    }
    // And as it comes, soon after the finger and later.
    for (const wait of [0, 100, 250, 500, 900]) {
      await finger(["down", 7, x, y], ["move", 7, x, y - 40], ["move", 7, x, y - 100], ["up", 7, x, y - 100]);
      await page.waitForTimeout(wait);
      await page.touchscreen.tap(x, seen.y + 200);
      await lands(`after ${wait} ms`);
    }
  });

  test(`${name} a quick second tap selects a word, but not once the page was moved in between`, async t => {
    const lines = Array.from({ length: 200 }, (_, index) => paragraph(`Line${index} and words`)).join("");
    const { page, finger, seen } = await phone(t, lines);
    const [x, y] = [seen.x + 45, seen.y + 200];
    // The browser counts the presses of one place by their time alone.
    const press = async (detail: number) => {
      await page.locator("#engineCanvas").evaluate((canvas, [x, y, detail]) => {
        for (const kind of ["mousedown", "mouseup"]) {
          canvas.dispatchEvent(new MouseEvent(kind, { bubbles: true, cancelable: true, button: 0, detail, clientX: x, clientY: y }));
        }
      }, [x, y, detail] as const);
      await tapped(page);
      await still(page);
      const [start, end] = await selection(page);
      return end - start;
    };
    assert.equal(await press(1), 0);
    const word = await press(2);
    assert.ok(word > 0, "a double tap");
    const was = await block(page);
    await finger(["down", 7, x, y + 100], ["move", 7, x, y + 60], ["move", 7, x, y], ["up", 7, x, y]);
    await still(page);
    assert.equal(await press(2), 0, "other text is there now");
    assert.ok(await block(page) > was);
    await caretBox(page);
    // From there on it counts anew.
    assert.ok(await press(3) > 0, "a double tap there");
  });

  test(`${name} a double click with a hair of the wheel in between still selects a word`, async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page } = await open(browser, origin);
    await openFile(page, "wheel.docx", docx(Array.from({ length: 200 }, (_, index) => paragraph(`Line${index} and words`)).join("")));
    await rich(page, { rev: "0" });
    await still(page);
    const canvas = (await page.locator("#engineCanvas").boundingBox())!;
    const scroll = async () => Number(await page.locator("#enginePanel").getAttribute("data-engine-scroll"));
    // On the first word of a line.
    await page.mouse.move(canvas.x + 72 + 16, canvas.y + 200);
    const press = async (clickCount: number) => {
      await page.mouse.down({ clickCount });
      await page.mouse.up({ clickCount });
      await still(page);
      const [start, end] = await selection(page);
      return end - start;
    };
    /** Between two clicks of a double click the wheel turns. How far the page went, and what is selected. */
    const between = async (by: number) => {
      assert.equal(await press(1), 0, "one click selects nothing");
      const was = await scroll();
      await page.evaluate(() => {
        const heard = window as unknown as { heard: boolean };
        heard.heard = false;
        window.addEventListener("wheel", () => { heard.heard = true; }, { once: true });
      });
      await page.mouse.wheel(0, by);
      await page.waitForFunction(() => (window as unknown as { heard: boolean }).heard);
      await still(page);
      return [Math.abs(await scroll() - was), await press(2)] as const;
    };
    const [top, up] = await between(-300);
    assert.equal(top, 0, "it is at the top already");
    assert.ok(up > 0, "a word, at the top");
    const [little, hair] = await between(1);
    assert.ok(little < 4, `a hair: ${little}`);
    assert.ok(hair > 0, "a word, after a hair of the wheel");
    const [far, other] = await between(300);
    assert.ok(far > 100, `the page went on: ${far}`);
    assert.equal(other, 0, "other text is there now");
  });

  test(`${name} a tap brings the caret also when the browser makes no press of the mouse of it`, async t => {
    const { page, finger, zoom, seen } = await phone(t, ["First", "Second", "Third"].map(text => paragraph(text)).join(""));
    const [x, y] = [seen.x + 60, seen.y + (72 + 8) * await zoom()];
    // The browser took this finger for itself.
    await page.locator("#engineCanvas").evaluate((canvas, [x, y]) => {
      for (const kind of ["pointerdown", "pointercancel"]) {
        canvas.dispatchEvent(new PointerEvent(kind, {
          pointerId: 7, pointerType: "touch", isPrimary: true, bubbles: true, clientX: x, clientY: y,
        }));
      }
    }, [x, y] as const);
    await page.waitForTimeout(600);
    assert.equal(await page.locator("#caretOverlay:focus").count(), 0);
    await finger(["down", 7, x, y], ["up", 7, x, y]);
    await tapped(page);
    assert.equal(await block(page), 0);
    // The caret stays where a key brought it since.
    await finger(["down", 7, x, y], ["up", 7, x, y]);
    await page.keyboard.press("ArrowDown");
    await page.waitForTimeout(600);
    await still(page);
    assert.equal(await block(page), 1);
    await page.keyboard.type("x");
    await page.waitForFunction(() => document.querySelector("#engine-node-1")?.textContent?.includes("x"));
    // A button that is pressed soon after such a tap keeps the keyboard, and the tap counts.
    await still(page);
    await finger(["down", 7, x, y], ["up", 7, x, y]);
    await page.locator("#langToggle").click();
    const focus = () => page.evaluate(() => document.activeElement?.id);
    const had = await focus();
    await page.waitForTimeout(600);
    assert.equal(await focus(), had, "the keyboard stays where the button left it");
    await still(page);
    assert.equal(await block(page), 0, "the caret is where was tapped");
  });

  test(`${name} Bold and Insert soon after a slow tap act where was tapped`, async t => {
    const { page, finger } = await phone(t, paragraph("First words") + paragraph("Last words"));
    await overlay(page).focus();
    await page.locator('#caretOverlay[aria-busy="false"][data-block="0"]').waitFor();
    await key(page, "Control+End");
    await still(page);
    assert.equal(await block(page), 1);
    // At the end of the last line. The browser makes no press of the mouse of these fingers.
    const behind = async () => {
      const box = await caretBox(page);
      return [Math.round(box.x + 40), Math.round(box.y + box.height / 2)] as const;
    };
    let [x, y] = await behind();
    const slowTap = () => finger(["down", 7, x, y], ["up", 7, x, y]);
    await key(page, "ArrowUp");
    await still(page);
    assert.equal(await block(page), 0);
    await select(page, 0, 5);
    await still(page);
    assert.deepEqual(await selection(page), [0, 5]);
    await slowTap();
    await page.locator("#richBold").click();
    await tapped(page);
    await still(page);
    assert.equal(await block(page), 1);
    assert.deepEqual(await selection(page), [10, 10]);
    await page.keyboard.type("x");
    await nodeIs(page, 1, "Last wordsx");
    await still(page);
    const xml = documentXml((await save(page)).bytes);
    assert.deepEqual([...xml.matchAll(/<w:r\b(?:(?!<\/w:r>)[^])*?<\/w:r>/g)].map(([run]) => run)
      .filter(run => /<w:b(?: w:val="(?:1|true)")?\/>/.test(run)).map(run => /<w:t\b[^>]*>([^<]*)/.exec(run)?.[1]), ["x"], xml);

    // The first saved copy put a button above the page, so the lines are further down now.
    await page.locator("#retryDownload").waitFor();
    await key(page, "End");
    await still(page);
    assert.equal(await block(page), 1);
    [x, y] = await behind();
    // A word whose worker broke is kept beside the document.
    await key(page, "ArrowUp");
    await key(page, "Home");
    await still(page);
    const line = await caretBox(page);
    await holdWorker(page);
    await drive(page, [{ kind: "start" }, { kind: "input", value: "keptFirst words", composing: true }]);
    await page.waitForTimeout(300);
    assert.ok(await page.evaluate(() => (window as unknown as { __break: () => number }).__break()) > 0);
    await page.locator('#enginePanel[data-engine-generation="2"][data-engine-status="ready"]').waitFor();
    await drive(page, [{ kind: "end" }]);
    await page.locator("#draftReview").waitFor({ state: "visible" });
    assert.equal(await page.locator("#draftText").textContent(), "kept");
    await page.locator("#draftApply:not([disabled])").waitFor();
    await still(page);
    assert.equal(await block(page), 0);
    const now = await caretBox(page);
    assert.ok(Math.abs(now.x - line.x) < 1 && Math.abs(now.y - line.y) < 1,
      `the page stays where it is when the kept word is shown: from ${line.x}, ${line.y} to ${now.x}, ${now.y}`);
    // The engine is held, so the tap surely is still looked up when the button is let go.
    const release = await holdWorker(page);
    await slowTap();
    await page.locator("#draftApply").click();
    assert.equal(await page.locator("#draftText").textContent(), "kept", "it is seen until it goes in");
    await release();
    await nodeIs(page, 1, "Last wordsxkept").catch(async error => {
      const state = await page.evaluate(() => {
        const caret = document.querySelector("#caretOverlay") as HTMLTextAreaElement;
        const { x, y } = document.querySelector("#docCaret")!.getBoundingClientRect();
        return {
          lines: [0, 1].map(index => document.querySelector("#engine-node-" + index)?.textContent),
          block: caret.getAttribute("data-block"), at: caret.selectionStart, busy: caret.getAttribute("aria-busy"), drawn: [x, y],
          kept: document.querySelector("#draftReview:not([hidden]) #draftText")?.textContent ?? "not shown any more",
          insert: document.querySelector("#draftApply")?.hasAttribute("disabled") ? "disabled" : "enabled",
        };
      });
      throw new Error(`the kept word is not where was tapped, at ${x}, ${y}: ${JSON.stringify(state)}`, { cause: error });
    });
    await nodeIs(page, 0, "First words");
    await page.locator("#draftReview").waitFor({ state: "hidden" });
  });

  test(`${name} the wheel works in the margin beside a page, and the outline keeps its own`, async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page } = await open(browser, origin);
    await page.setViewportSize({ width: 1440, height: 900 });
    await openFile(page, "wide.docx", docx(Array.from({ length: 200 }, (_, index) => paragraph(`Line ${index}`)).join("")));
    await rich(page, { rev: "0" });
    await still(page);
    const scroll = async () => Number(await page.locator("#enginePanel").getAttribute("data-engine-scroll"));
    const stage = (await page.locator("#pdfViewport").boundingBox())!;
    const y = stage.y + 200;
    for (const x of [stage.x - 30, stage.x + stage.width + 30]) {
      assert.equal(await page.evaluate(([x, y]) => document.elementFromPoint(x, y)?.id, [x, y] as const), "enginePanel");
      const was = await scroll();
      await page.mouse.move(x, y);
      await page.mouse.wheel(0, 200);
      await page.waitForFunction(was =>
        Number(document.querySelector("#enginePanel")!.getAttribute("data-engine-scroll")) > was, was);
      await still(page);
    }
    const was = await scroll();
    await page.locator(".document-outline").hover();
    await page.mouse.wheel(0, 200);
    await page.waitForFunction(() => document.querySelector(".document-outline")!.scrollTop > 0);
    await page.waitForTimeout(300);
    assert.equal(await scroll(), was);
    // With Ctrl or Cmd the browser zooms, and the document stays where it is.
    const turn = (keys: WheelEventInit) => page.locator("#engineCanvas").evaluate((canvas, keys) => {
      canvas.dispatchEvent(new WheelEvent("wheel", { bubbles: true, cancelable: true, deltaY: 100, ...keys }));
    }, keys);
    for (const keys of [{ ctrlKey: true }, { metaKey: true }]) {
      await turn(keys);
      await page.waitForTimeout(300);
      assert.equal(await scroll(), was, JSON.stringify(keys));
    }
    await turn({});
    await page.waitForFunction(was =>
      Number(document.querySelector("#enginePanel")!.getAttribute("data-engine-scroll")) > was, was);
  });

  test(`${name} the wheel turns a fitted page also where the picture is not there yet`, async t => {
    const lines = Array.from({ length: 700 }, (_, index) => paragraph(`Line ${index}`)).join("");
    const { page, finger, scroll, zoom, seen } = await phone(t, lines, { reducedMotion: "no-preference" });
    const [x, y] = [seen.x + 60, seen.y + 300];
    const under = () => page.evaluate(([x, y]) => document.elementFromPoint(x, y)?.id, [x, seen.y + 200] as const);
    const release = await holdWorker(page);
    await finger(["down", 7, x, y], ["move", 7, x, y - 40], ["move", 7, x, y - 100], ["up", 7, x, y - 100]);
    // The glide is over, and the engine is held: only the wheel moves the page from here on.
    let top = -1;
    while (top !== await scroll()) {
      top = await scroll();
      await page.waitForTimeout(300);
    }
    assert.equal(await under(), "pdfViewport", "the picture is out of view");
    await page.mouse.move(x, seen.y + 200);
    // How far the wheel turns is what the browser tells the page.
    await page.evaluate(() => {
      const turned = window as unknown as { turned: number };
      turned.turned = 0;
      window.addEventListener("wheel", ev => { turned.turned += ev.deltaY; }, { capture: true, passive: true });
    });
    const turns = async (by: number, what: string) => {
      const before = await page.evaluate(() => (window as unknown as { turned: number }).turned);
      await page.mouse.wheel(0, by);
      await page.waitForFunction(was =>
        document.querySelector("#enginePanel")!.getAttribute("data-engine-scroll") !== was, String(top));
      await page.waitForTimeout(300);
      const [now, turned] = [await scroll(), await page.evaluate(() => (window as unknown as { turned: number }).turned) - before];
      assert.ok(turned * by > 0 && Math.abs(now - top - turned / await zoom()) < 3, `${what}, by ${turned}: from ${top} to ${now}`);
      top = now;
    };
    await turns(200, "down");
    await turns(-100, "up");
    await release();
    await still(page);
    assert.equal(await under(), "engineCanvas", "the picture is there again");
    await turns(100, "once on the picture");
  });

  test(`${name} two fingers that tap on a large screen place no caret`, async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page } = await open(browser, origin);
    await fingers(page);
    await openFile(page, "wide.docx", docx(paragraph("First") + paragraph("Last")));
    await rich(page, { rev: "0" });
    await still(page);
    const tap = (...ids: number[]) => page.locator("#engineCanvas").evaluate((canvas, ids) => {
      const { left, top } = canvas.getBoundingClientRect();
      for (const kind of ["pointerdown", "pointerup"]) {
        for (const id of ids) {
          canvas.dispatchEvent(new PointerEvent(kind, {
            pointerId: id, pointerType: "touch", isPrimary: id === 7, bubbles: true, clientX: left + 60 + id * 20, clientY: top + 80,
          }));
        }
      }
    }, ids);
    await tap(7, 8);
    await page.waitForTimeout(700);
    await still(page);
    assert.equal(await page.locator("#caretOverlay:focus").count(), 0, "no keys");
    assert.equal(await overlay(page).getAttribute("data-block"), null, "no caret");
    // One finger that does the same brings both.
    await tap(7);
    await tapped(page);
    assert.equal(await block(page), 0);
  });

  test(`${name} a finger that rested on a fitted page takes the selection along`, async t => {
    const text = "women now mow ".repeat(30);
    const { page, finger, zoom, stage, seen } = await phone(t, paragraph(text));
    const left = await stage.getAttribute("data-left");
    const y = seen.y + (72 + 8) * await zoom();
    await finger(["down", 7, seen.x + 80, y]);
    await page.waitForFunction(() => {
      const el = document.querySelector("#caretOverlay") as HTMLTextAreaElement;
      return el.selectionStart < el.selectionEnd;
    });
    await still(page);
    const [start, end] = await selection(page);
    const to = seen.x + 280;
    await finger(["move", 7, seen.x + 180, y], ["move", 7, to, y]);
    await page.waitForFunction(before =>
      (document.querySelector("#caretOverlay") as HTMLTextAreaElement).selectionEnd > before + 10, end);
    await finger(["up", 7, to, y]);
    await still(page);
    const grown = await selection(page);
    assert.equal(grown[0], start);
    assert.match(text.slice(...grown as [number, number]), /^\w+ .*(\w| )$/);
    // It ends with the word under the finger.
    const drawn = (await page.locator("#docSelection").boundingBox())!;
    assert.ok(Math.abs(drawn.x + drawn.width - to) < 40, `${JSON.stringify(drawn)} and ${to}`);
    assert.equal(await stage.getAttribute("data-left"), left, "the page did not move");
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
}
