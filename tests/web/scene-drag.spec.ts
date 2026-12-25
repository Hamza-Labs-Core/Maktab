/**
 * Diagrams under the pointer: pages and zoom, sizes from the centre, what is dragged, and the
 * ends and bends of connectors, with the mouse, fingers and keys. In all three engines.
 *
 * A file of its own next to scene.spec.ts, so that each has its time.
 */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { chromium, firefox, webkit } from "playwright";
import { auditIcons } from "./icons.ts";
import { dragBy, finger, num, waitNum } from "./scene-kit.ts";
import {
  aDragGivenUpLeavesNothing, aSlowOrBrokenWorkerShowsNoOldPlace, crowdedDrawio, howFastItFollows, otherPixels, settledPicture,
  theDragIsDrawnAsItWillBe, wiredDrawio, aNewConnectorIsClearOnADarkPage,
} from "./drag-kit.ts";
import {
  aDragThatCannotBeSentIsTold, aHeldArrowKeyIsOneStep, aHandleGivenUpOrBrokenIsBack, aPinchOnAHandleOnlyZooms, bentDrawio,
  everyHandleIsDrawnAsItWillBe, theKeysDoTheSame, theViewGoesToTheFocus,
} from "./line-kit.ts";
import { twoPageDrawio, serve, openApp, setLang, closeDoc, discardDoc, readDownload, portsOpener, WORDS } from "./diagram-kit.ts";

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();
  const openPorts = portsOpener(engine);

  test(name + " diagram pages as tabs, zoom by buttons, list, Ctrl+wheel and pinch, and fit", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    await page.locator("#fileInput").setInputFiles({
      name: "pages.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: twoPageDrawio(),
    });
    const editor = page.locator("#rosoomEditor");
    await page.locator('#rosoomEditor[data-rosoom-nodes="1"][data-rosoom-page="0"]').waitFor();
    const tabs = page.locator('#rosoomPageTabs [role="tab"]');
    assert.equal(await tabs.count(), 2);
    assert.deepEqual(await tabs.allInnerTexts(), ["Plan", "خطة"]);
    assert.equal(await tabs.nth(0).getAttribute("aria-selected"), "true");

    // A tab shows its page; the arrow keys move along the tabs.
    await tabs.nth(1).click();
    await page.locator('#rosoomEditor[data-rosoom-nodes="3"][data-rosoom-page="1"]').waitFor();
    assert.equal(await tabs.nth(1).getAttribute("aria-selected"), "true");
    await page.locator('#rosoomPageTabs [aria-selected="true"]').focus();
    await page.keyboard.press("ArrowLeft");
    await page.locator('#rosoomEditor[data-rosoom-nodes="1"][data-rosoom-page="0"]').waitFor();
    await page.keyboard.press("ArrowRight");
    await page.locator('#rosoomEditor[data-rosoom-page="1"]').waitFor();

    // Zoom buttons, the zoom list and fit.
    const zoom = async () => Number(await editor.getAttribute("data-rosoom-zoom"));
    assert.equal(await zoom(), 100);
    await page.locator("#rosoomZoomIn").click();
    await page.locator('#rosoomEditor[data-rosoom-zoom="125"]').waitFor();
    await page.locator("#rosoomZoomOut").click();
    await page.locator('#rosoomEditor[data-rosoom-zoom="100"]').waitFor();
    await page.locator("#rosoomZoomLevel").selectOption("200");
    await page.locator('#rosoomEditor[data-rosoom-zoom="200"]').waitFor();
    assert.equal(await page.locator("#rosoomZoomLevel").inputValue(), "200");
    await page.locator("#rosoomFitPage").click();
    await page.waitForFunction(() => Number(document.querySelector("#rosoomEditor")?.getAttribute("data-rosoom-zoom")) !== 200);
    const fitted = await zoom();

    // Ctrl+wheel zooms around the pointer; the wheel alone moves the page.
    const canvas = page.locator("#engineCanvas, canvas.engine-canvas").first();
    const box = (await canvas.boundingBox())!;
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await page.keyboard.down("Control");
    await page.mouse.wheel(0, -300);
    await page.keyboard.up("Control");
    await page.waitForFunction(f => Number(document.querySelector("#rosoomEditor")?.getAttribute("data-rosoom-zoom")) > f, fitted);
    const zoomed = await zoom();
    await page.mouse.wheel(0, 120);
    await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
    assert.equal(await zoom(), zoomed, "the wheel alone does not zoom");

    // Two fingers spreading apart zoom in.
    await canvas.evaluate(el => {
      const r = el.getBoundingClientRect();
      const cx = r.left + r.width / 2;
      const cy = r.top + r.height / 2;
      const send = (type: string, id: number, x: number) =>
        el.dispatchEvent(new PointerEvent(type, {
          pointerId: id, pointerType: "touch", isPrimary: id === 11, clientX: x, clientY: cy, bubbles: true, buttons: type === "pointerup" ? 0 : 1,
        }));
      send("pointerdown", 11, cx - 20);
      send("pointerdown", 12, cx + 20);
      for (let step = 1; step <= 5; step++) {
        send("pointermove", 12, cx + 20 + step * 12);
      }
      send("pointerup", 11, cx - 20);
      send("pointerup", 12, cx + 80);
    });
    await page.waitForFunction(z => Number(document.querySelector("#rosoomEditor")?.getAttribute("data-rosoom-zoom")) > z, zoomed);
    // The pinch moved nothing in the diagram.
    assert.equal(await page.locator("#rosoomUndo").isDisabled(), true);

    // The page tabs and zoom controls are icons with tooltips, named in both languages.
    for (const lang of ["ar", "en"]) {
      await setLang(page, lang);
      const ids = (await auditIcons(page, lang)).map(i => i.id);
      for (const id of ["rosoomZoomIn", "rosoomZoomOut", "rosoomFitPage"]) {
        assert.ok(ids.includes(id), id + " should be an icon with a tooltip");
      }
      const level = page.locator("#rosoomZoomLevel");
      const tip = await level.getAttribute("aria-describedby");
      assert.equal(await page.locator("#" + tip + " .tip-text").textContent(), await level.getAttribute("aria-label"));
      assert.equal(/[\u0600-\u06FF]/.test((await level.getAttribute("aria-label"))!), lang === "ar");
      assert.ok(await page.locator("#rosoomPageTabs").getAttribute("aria-label"));
    }
    assert.deepEqual(errors, []);
  });

  test(name + " Ctrl resizes from the centre, and a second drag before the first is confirmed is kept", async t => {
    const { page } = await openPorts(t);
    const box = "#rosoomSelectionOverlay";
    await page.locator(box).waitFor();
    const at = async () => [
      await num(page, box, "data-node-x"), await num(page, box, "data-node-y"),
      await num(page, box, "data-node-w"), await num(page, box, "data-node-h"),
    ];
    const [x, y, w, h] = await at();
    // Ctrl: both sides move, the centre stays.
    await dragBy(page, "#rosoomResizeHandle-e", 30, 0, { keys: ["Control"] });
    await waitNum(page, box, "data-node-w", w + 60);
    const [x2, y2, w2, h2] = await at();
    assert.ok(Math.abs(x2 - (x - 30)) <= 2, `left edge ${x2}`);
    assert.ok(Math.abs(x2 + w2 / 2 - (x + w / 2)) <= 2, "the centre stays");
    assert.deepEqual([y2, h2], [y, h]);
    await page.locator("#rosoomUndo:enabled").click();
    await waitNum(page, box, "data-node-w", w);

    // Two moves made one after the other, without waiting: both count. Alt turns
    // snapping off, so the shape lands exactly where it is dropped, not on a guide.
    const rev = Number(await page.locator("#rosoomEditor").getAttribute("data-rosoom-rev"));
    await dragBy(page, box, 40, 0, { keys: ["Alt"] });
    await dragBy(page, box, 0, 30, { keys: ["Alt"] });
    await page.locator(`#rosoomEditor[data-rosoom-rev="${rev + 2}"]`).waitFor();
    await waitNum(page, box, "data-node-x", x + 40);
    await waitNum(page, box, "data-node-y", y + 30);
  });

  test(name + " a new connector is clear on a dark page while it is drawn and after it", async t => {
    const { page, load, errors } = await openPorts(t);
    await closeDoc(page);
    for (const [lang, file] of [["en", "Contract_approval"], ["ar", "اعتماد_العقود"]] as const) {
      await setLang(page, lang);
      await load(readFileSync(new URL(`./fixtures/desktop/${file}-dark.drawio`, import.meta.url)), 9);
      await aNewConnectorIsClearOnADarkPage(page, "#1C1F24");
      await discardDoc(page);
    }
    assert.deepEqual(errors, []);
  });

  for (const lang of ["en", "ar"]) {
    test(name + " what is dragged in a diagram is drawn as it will be, with its connectors: " + lang, async t => {
      const { page, load, errors } = await openPorts(t);
      await setLang(page, lang);
      await closeDoc(page);
      await load(wiredDrawio(), 3);
      await theDragIsDrawnAsItWillBe(page, lang);
      assert.deepEqual(errors, []);
    });
  }

  for (const lang of ["en", "ar"] as const) {
    test(name + " the ends and bends of a connector are drawn as they will be, and are saved: " + lang, async t => {
      const { page, load, errors } = await openPorts(t);
      await setLang(page, lang);
      await closeDoc(page);
      await load(bentDrawio(), 3);
      await everyHandleIsDrawnAsItWillBe(page, lang, async () => {
        const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
        const saved = await readDownload(file);
        await closeDoc(page);
        await load(saved, 3);
        return saved.toString();
      });
      assert.deepEqual(errors, []);
    });

    test(name + " the ends and bends of a connector from the keyboard, each with a name: " + lang, async t => {
      const { page, load, errors } = await openPorts(t);
      await setLang(page, lang);
      await closeDoc(page);
      await load(bentDrawio(), 3);
      await theKeysDoTheSame(page, WORDS[lang]!);
      const ids = (await auditIcons(page, lang)).map(icon => icon.id);
      assert.ok(ids.includes("rosoomLine0"), "the handles are looked at too: " + ids);
      await aDragThatCannotBeSentIsTold(page, WORDS[lang]!);
      await theViewGoesToTheFocus(page);
      assert.deepEqual(errors, []);
    });

    test(name + " an arrow key that is held down in a diagram is one undo step: " + lang, async t => {
      const { page, load, errors } = await openPorts(t);
      await setLang(page, lang);
      await closeDoc(page);
      await load(bentDrawio(), 3);
      await aHeldArrowKeyIsOneStep(page);
      assert.deepEqual(errors, []);
    });
  }

  test(name + " a bend that is given up is back: a finger, Escape, a double click, a broken worker", async t => {
    const { page, load } = await openPorts(t);
    await closeDoc(page);
    await load(bentDrawio(), 3);
    await aHandleGivenUpOrBrokenIsBack(page);
  });

  test(name + " two fingers zoom a diagram when the first is on a handle, and nothing is changed", async t => {
    const { page, load, errors } = await openPorts(t);
    await closeDoc(page);
    await load(bentDrawio(), 3);
    await aPinchOnAHandleOnlyZooms(page);
    assert.deepEqual(errors, []);
  });

  test(name + " a drag in a diagram that is given up leaves nothing: no shape, Escape, a finger", async t => {
    const { page, load, errors } = await openPorts(t);
    await closeDoc(page);
    await load(wiredDrawio(), 3);
    await aDragGivenUpLeavesNothing(page);
    assert.deepEqual(errors, []);
  });

  test(name + " a drag in a diagram never shows the old place again: slow worker, broken worker", async t => {
    const { page, load } = await openPorts(t);
    await closeDoc(page);
    await load(wiredDrawio(), 3);
    await aSlowOrBrokenWorkerShowsNoOldPlace(page);
  });

  test(name + " the picture follows a drag in a diagram of 500 shapes and 499 connectors: measured", async t => {
    const { page, load, errors } = await openPorts(t);
    await closeDoc(page);
    await load(crowdedDrawio(500), 500);
    const seen = await howFastItFollows(page, "#rosoomSelectionOverlay", 60);
    const size = await page.locator("#engineCanvas").evaluate((el: HTMLCanvasElement) => `${el.width}x${el.height}`);
    t.diagnostic(`${name}: ${seen.pictures} pictures of ${size} for 60 moves, ${seen.middle} ms from one to the next, at most ${seen.slowest} ms`);
    // Measured on the test machines: 75 to 103 ms from one to the next, and at most 111 ms.
    assert.ok(seen.pictures > 3 && seen.middle <= 400 && seen.slowest <= 1000, "it follows while it is dragged: " + JSON.stringify({ ...seen, rest: "", during: "" }));
    await page.mouse.up();
    await page.locator('#rosoomEditor[data-rosoom-rev="1"]').waitFor();
    assert.equal(await otherPixels(page, seen.during, await settledPicture(page)), 0);
    assert.deepEqual(errors, []);
  });
}
