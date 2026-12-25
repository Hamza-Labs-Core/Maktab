/**
 * S01-06 browser contract (Rosoom): diagram worker backed by upstream `rosoom-core` +
 * `rosoom-render`, create/move/resize/rotate/connect/Arabic-IME-label/undo, save and reopen
 * `.drawio` and labeled single-page `.svg`, RTL outline without mirroring artwork, both
 * Bitmap and StraightRgba8 pixel transports, inert SVG security (scripts & remote URLs),
 * worker-crash recovery, budget gates, and redacted telemetry across Chromium, Firefox,
 * and WebKit.
 */

import assert from "node:assert/strict";
import { test } from "node:test";
import { chromium, firefox, webkit } from "playwright";
import {
  COLD_DOCUMENT_BUDGET_BYTES, LAUNCHER_BUDGET_BYTES, evaluateColdDocumentBudget, evaluateLauncherBudget,
  stagedDocument, stagedLauncher,
} from "./measure-transfer.ts";
import { saveMatrix } from "./save-matrix.ts";
import { auditIcons } from "./icons.ts";
import {
  aWordFinishedLateStaysInItsText, closingAsksAboutTypedText, digitsKeepTheFile, dragBy, fieldHasTheEngineFonts, handleNames,
  keysLeaveAReturnedTextAlone, theFrameGivesWayToOtherShapes, theFrameHoldsATextOnACard, finger, theFrameLosesNoLetter,
  theFrameMovesTheShapeWhileTyping, theFrameTakesOnlyTheMainButton, theWheelWorksOverTheFrame, aRefusedTextMovesWithItsShape,
  longNamesKeepTheirStart, num, openText, slowTextIsSavedAfterStay, tap, textIsOver, typedTextOutlivesAFault, textStaysInSight,
  aTextEnteredAgainIsNotShownWhereItWas, typedTextStaysWhenTheEngineIsLate,
  thePictureKeepsItsSize, pressStep, watchStepKeys, titleKeepsItsStart, typeOver, waitNum,
} from "./scene-kit.ts";
import { isAt, revision } from "./drag-kit.ts";
import {
  dir, portsDrawio, INERT_REMOTE_SVG, SCRIPT_SVG, largeDrawio, nearlyFullDrawio, serve, openApp, setLang, closeDoc, readDownload,
  assertSceneTelemetryRedacted, SCENE, portsOpener,
} from "./diagram-kit.ts";

test("chromium Save matrix across editors in both languages", async t => {
  const { origin } = await serve(t);
  const browser = await chromium.launch();
  t.after(() => browser.close());
  await saveMatrix(browser, origin);
});

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();
  const openPorts = portsOpener(engine);

  test(name + " Rosoom editor: ports.drawio edit/connect/Arabic IME/undo, save/reopen, SVG security, RTL and RGBA", async t => {
    const { state, origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log, external, errors } = await openApp(browser, origin, false);

    // Budget gates hold for launcher and cold Rosoom worker with zero sibling workers.
    const launcherReport = evaluateLauncherBudget(stagedLauncher(dir));
    assert.ok(launcherReport.ok && launcherReport.totalBytes <= LAUNCHER_BUDGET_BYTES, launcherReport.violations.join(", "));
    const rosoomCold = evaluateColdDocumentBudget([...stagedLauncher(dir), ...stagedDocument(dir, "rosoom")]);
    assert.ok(rosoomCold.ok && rosoomCold.totalBytes <= COLD_DOCUMENT_BUDGET_BYTES, rosoomCold.violations.join(", "));

    await setLang(page, "ar");

    // Open ports.drawio fixture.
    await page.locator("#fileInput").setInputFiles({
      name: "ports.drawio",
      mimeType: "application/vnd.jgraph.mxfile",
      buffer: portsDrawio,
    });
    await page.locator('#rosoomEditor[data-rosoom-nodes="2"][data-rosoom-edges="1"]').waitFor();
    await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor();

    // Verify no sibling workers were loaded.
    const lazyServed = state.served.map(s => s.path);
    for (const sibling of ["wathaeq", "nosos", "jadawel", "shara2e7"]) {
      assert.ok(!lazyServed.some(p => p.includes(`maktab-wasm-${sibling}`)), `unexpected sibling ${sibling}`);
    }

    // RTL UI does not mirror physical diagram canvas stage.
    assert.equal(await page.evaluate(() => document.documentElement.dir), "rtl");
    assert.equal(await page.locator("#pdfViewport").getAttribute("dir"), "ltr");

    // Add a third node, select it, nudge, resize, rotate, and compose Arabic/mixed label.
    await page.locator("#rosoomAddRect").click();
    await page.locator('#rosoomEditor[data-rosoom-nodes="3"]').waitFor();
    await page.locator('#rosoomOutlineList .scene-outline-item[data-target-kind="node"]').nth(0).locator("button").click();
    await page.locator("#rosoomSelectionOverlay").waitFor();
    await page.locator("#pdfViewport").scrollIntoViewIfNeeded();

    // P2.6: Pointer resize handle drag on Rosoom canvas.
    const wBeforeResize = Number(await page.locator("#rosoomSelectionOverlay").getAttribute("data-node-w"));
    await page.locator("#rosoomResizeHandle").scrollIntoViewIfNeeded();
    const resizeBox = await page.locator("#rosoomResizeHandle").boundingBox();
    assert.ok(resizeBox, "expected Rosoom resize handle");
    await page.mouse.move(resizeBox.x + resizeBox.width / 2, resizeBox.y + resizeBox.height / 2);
    await page.mouse.down();
    await page.mouse.move(resizeBox.x + resizeBox.width / 2 + 40, resizeBox.y + resizeBox.height / 2 + 30, { steps: 4 });
    await page.mouse.up();
    await page.waitForFunction(
      prev => Number(document.querySelector("#rosoomSelectionOverlay")?.getAttribute("data-node-w")) > prev,
      wBeforeResize,
    );

    // P2.6: Pointer rotate handle drag on Rosoom canvas.
    const angleBefore = Number(await page.locator("#rosoomSelectionOverlay").getAttribute("data-node-angle"));
    await page.locator("#rosoomRotateHandle").scrollIntoViewIfNeeded();
    const rotBox = await page.locator("#rosoomRotateHandle").boundingBox();
    assert.ok(rotBox, "expected Rosoom rotate handle");
    await page.mouse.move(rotBox.x + rotBox.width / 2, rotBox.y + rotBox.height / 2);
    await page.mouse.down();
    await page.mouse.move(rotBox.x + rotBox.width / 2 + 60, rotBox.y + rotBox.height / 2 + 60, { steps: 4 });
    await page.mouse.up();
    await page.waitForFunction(
      prev => Number(document.querySelector("#rosoomSelectionOverlay")?.getAttribute("data-node-angle")) !== prev,
      angleBefore,
    );

    // P2.6: Arrow-key nudge and Shift+Arrow larger-step nudge on #pdfViewport.
    const xBeforeNudge = Number(await page.locator("#rosoomSelectionOverlay").getAttribute("data-node-x"));
    await page.locator("#pdfViewport").focus();
    await page.keyboard.press("ArrowRight");
    await page.waitForFunction(
      prev => Number(document.querySelector("#rosoomSelectionOverlay")?.getAttribute("data-node-x")) >= prev + 10,
      xBeforeNudge,
    );
    const xAfterSmallNudge = Number(await page.locator("#rosoomSelectionOverlay").getAttribute("data-node-x"));
    await page.keyboard.press("Shift+ArrowRight");
    await page.waitForFunction(
      prev => Number(document.querySelector("#rosoomSelectionOverlay")?.getAttribute("data-node-x")) >= prev + 45,
      xAfterSmallNudge,
    );

    // P2.6: Port-to-port connector drag from node 1 East port onto node 2.
    await page.locator("#pdfViewport").scrollIntoViewIfNeeded();
    const canvasBox = await page.locator("#engineCanvas").boundingBox();
    const portBox = await page.locator("#rosoomPortEast").boundingBox();
    assert.ok(canvasBox && portBox, "expected Rosoom canvas and East port handle");
    await page.mouse.move(portBox.x + portBox.width / 2, portBox.y + portBox.height / 2);
    await page.mouse.down();
    await page.mouse.move(canvasBox.x + 460, canvasBox.y + 155, { steps: 5 });
    await page.mouse.up();
    await page.locator('#rosoomEditor[data-rosoom-edges="2"]').waitFor();

    // Select node 3 and compose Arabic/mixed label + keyboard-accessible controls.
    await page.locator('#rosoomOutlineList .scene-outline-item[data-target-kind="node"]').nth(2).locator("button").click();
    await page.locator("#rosoomNudgeRight").click();
    await page.locator("#rosoomResizeLarger").click();
    await page.locator("#rosoomRotate15").click();

    // Compose Arabic + Latin + arrow + Arabic-Indic numeral label and commit as 1 undo step.
    const arabicLabel = "مُدْخَل A → ٢";
    await typeOver(page, arabicLabel);
    assert.equal(await page.locator("#sceneText").getAttribute("dir"), "rtl");
    await page.keyboard.press("Enter");
    await page.locator("#rosoomOutlineList").getByText(arabicLabel, { exact: true }).waitFor();

    // One-step undo reverts the label, redo restores it.
    await page.locator("#rosoomUndo").click();
    await page.waitForFunction(lbl => !document.querySelector("#rosoomOutlineList")?.textContent?.includes(lbl), arabicLabel);
    await page.locator("#rosoomRedo").click();
    await page.locator("#rosoomOutlineList").getByText(arabicLabel, { exact: true }).waitFor();

    // Connect node 2 -> node 3 via keyboard-accessible port button too.
    await page.locator('#rosoomOutlineList .scene-outline-item[data-target-kind="node"]').nth(1).locator("button").click();
    await page.locator("#rosoomConnectBtn").click();
    await page.locator('#rosoomOutlineList .scene-outline-item[data-target-kind="node"]').nth(2).locator("button").click();
    await page.locator("#rosoomConnectBtn").click();
    await page.locator('#rosoomEditor[data-rosoom-edges="3"]').waitFor();

    // Save .drawio copy and single-page .svg export.
    const [drawioDl] = await Promise.all([
      page.waitForEvent("download"),
      page.locator("#btnSaveTop").click(),
    ]);
    const savedDrawio = await readDownload(drawioDl);
    assert.match(savedDrawio.toString("utf8"), /<mxfile/);
    assert.ok(savedDrawio.toString("utf8").includes(arabicLabel));

    const [svgDl] = await Promise.all([
      page.waitForEvent("download"),
      page.locator("#rosoomExportSvg").click(),
    ]);
    const savedSvg = await readDownload(svgDl);
    assert.match(savedSvg.toString("utf8"), /<svg/);

    // Close and reopen saved .drawio to verify roundtrip persistence.
    await closeDoc(page);
    await page.locator("#fileInput").setInputFiles({
      name: "saved.drawio",
      mimeType: "application/vnd.jgraph.mxfile",
      buffer: savedDrawio,
    });
    await page.locator('#rosoomEditor[data-rosoom-nodes="3"][data-rosoom-edges="3"]').waitFor();
    await page.locator("#rosoomOutlineList").getByText(arabicLabel, { exact: true }).waitFor();
    await closeDoc(page);

    // Security: inert SVG with remote image loads read-only with zero external fetches.
    await page.locator("#fileInput").setInputFiles({
      name: "remote.svg",
      mimeType: "image/svg+xml",
      buffer: INERT_REMOTE_SVG,
    });
    await page.locator("#rosoomReadOnlySvgBanner").waitFor();
    assert.equal(await page.locator("#btnKeepTop").isVisible(), false);
    assert.doesNotMatch(await page.locator("#modeChip").getAttribute("aria-label") ?? "", /Editing in your browser|التحرير في متصفحك/);
    const [svgCopy] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    assert.deepEqual(await readDownload(svgCopy), INERT_REMOTE_SVG);
    assert.match(svgCopy.suggestedFilename(), /\.svg$/);
    await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor();
    await closeDoc(page);

    // Security: SVG containing <script> is rejected closed without executing script.
    await page.locator("#fileInput").setInputFiles({
      name: "evil.svg",
      mimeType: "image/svg+xml",
      buffer: SCRIPT_SVG,
    });
    // Refused, not only slow: the message is on screen before the script is looked for.
    await page.locator('#enginePanel[data-engine-status="stopped"]').waitFor();
    assert.equal(await page.evaluate(() => (window as unknown as { __xss?: number }).__xss), undefined);
    assert.equal(await page.locator("#enginePanel script, #pdfViewport script").count(), 0);

    // Forced StraightRgba8 fallback path renders Rosoom cleanly.
    const rgbaCtx = await openApp(browser, origin, true);
    await rgbaCtx.page.locator('[data-app="rosoom"]').click();
    await rgbaCtx.page.locator('#enginePanel[data-engine-status="ready"][data-engine-mode="straight_rgba8"]:not([data-engine-frames="0"])').waitFor();
    await rgbaCtx.context.close();

    // Worker trap during Rosoom session recovers cleanly without losing acknowledged edits.
    state.traps.push(10);
    const trapCtx = await openApp(browser, origin, false);
    await trapCtx.page.locator("#fileInput").setInputFiles({
      name: "ports.drawio",
      mimeType: "application/vnd.jgraph.mxfile",
      buffer: portsDrawio,
    });
    await trapCtx.page.locator('#rosoomEditor[data-rosoom-nodes="2"]').waitFor();
    for (let i = 0; i < 6; i++) {
      if ((await trapCtx.page.locator("#enginePanel").getAttribute("data-engine-generation")) === "2") break;
      await trapCtx.page.locator("#rosoomAddRect").click();
      await trapCtx.page.waitForTimeout(120);
    }
    await trapCtx.page.locator('#enginePanel[data-engine-generation="2"][data-engine-status="ready"]').waitFor();
    await trapCtx.context.close();

    assert.deepEqual(errors, []);
    assert.deepEqual(external, []);
    assertSceneTelemetryRedacted(log);
  });
  test(name + " diagram handles, saved labels and icons follow PowerPoint", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    await page.locator("#fileInput").setInputFiles({
      name: "ports.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: portsDrawio,
    });
    const item = (i: number) =>
      page.locator('#rosoomOutlineList .scene-outline-item[data-target-kind="node"]').nth(i).locator("button");
    await page.locator('#rosoomEditor[data-rosoom-nodes="2"]').waitFor();
    await item(0).click();
    const box = "#rosoomSelectionOverlay";
    await page.locator(box).waitFor();

    // Every control and handle is an icon whose tooltip is its name, in both languages.
    for (const lang of ["ar", "en"]) {
      await setLang(page, lang);
      const ids = (await auditIcons(page, lang)).map(i => i.id);
      for (const id of ["rosoomAddRect", "rosoomUndo", "btnSaveTop", "rosoomResizeHandle-nw", "rosoomRotateHandle"]) {
        assert.ok(ids.includes(id), id + " should be an icon with a tooltip");
      }
      const handles = await handleNames(page, box);
      assert.equal(handles.length, 13, "8 sizes, 1 turn and 4 connectors");
      assert.equal(new Set(handles.map(h => h.label)).size, 13, "each handle has its own name");
    }

    const at = async () => [
      await num(page, box, "data-node-x"), await num(page, box, "data-node-y"),
      await num(page, box, "data-node-w"), await num(page, box, "data-node-h"),
    ];
    const [x, y, w, h] = await at();
    // The left edge moves and the right edge stays.
    await dragBy(page, "#rosoomResizeHandle-w", -40, 25);
    await waitNum(page, box, "data-node-x", x - 40);
    assert.deepEqual(await at(), [x - 40, y, w + 40, h]);
    await page.locator("#rosoomUndo:enabled").click();
    await waitNum(page, box, "data-node-x", x);

    // Shift keeps the proportions from a corner.
    await dragBy(page, "#rosoomResizeHandle", 80, 0, { keys: ["Shift"] });
    await waitNum(page, box, "data-node-w", w + 80);
    assert.ok(Math.abs((await num(page, box, "data-node-h")) - h * (w + 80) / w) <= 2);
    await page.locator("#rosoomUndo:enabled").click();
    await waitNum(page, box, "data-node-w", w);

    // Alt turns the 10 px grid off.
    await dragBy(page, "#rosoomResizeHandle", 33, 13, { keys: ["Alt"] });
    await waitNum(page, box, "data-node-w", w + 33, 1);
    await page.locator("#rosoomUndo:enabled").click();
    await waitNum(page, box, "data-node-w", w);

    // Shift turns in 15 degree steps.
    await dragBy(page, "#rosoomRotateHandle", 90, 30, { keys: ["Shift"] });
    await page.waitForFunction(() => {
      const turn = Number(document.querySelector("#rosoomSelectionOverlay")?.getAttribute("data-node-angle"));
      return turn > 0 && turn % 15 === 0;
    });
    await page.locator("#rosoomUndo:enabled").click();
    await waitNum(page, box, "data-node-angle", 0, 0);

    // A shaky click, the right button and Escape leave the shape where it was.
    await dragBy(page, "#rosoomResizeHandle", 2, 2);
    await dragBy(page, "#rosoomResizeHandle", 60, 60, { button: "right" });
    await page.keyboard.press("Escape");
    await dragBy(page, "#rosoomResizeHandle", 60, 60, { release: false });
    await waitNum(page, box, "data-node-w", w + 60);
    await page.keyboard.press("Escape");
    await waitNum(page, box, "data-node-w", w, 0);
    await page.mouse.up();
    // A nudge after them is the only new edit, so nothing was sent in between.
    await page.locator("#rosoomNudgeRight").click();
    await waitNum(page, box, "data-node-x", x + 10);
    await page.locator("#rosoomUndo:enabled").click();
    await waitNum(page, box, "data-node-x", x);
    assert.deepEqual(await at(), [x, y, w, h]);

    // A label typed and left is saved, and Undo shows it gone.
    const before = await item(0).innerText();
    await typeOver(page, "typed and left");
    await item(1).click();
    await page.locator("#rosoomOutlineList").getByText("typed and left").waitFor();
    await item(0).click();
    assert.equal(await (await openText(page)).inputValue(), "typed and left");
    await page.locator("#rosoomUndo:enabled").click();
    await item(0).filter({ hasNotText: "typed and left" }).waitFor();
    assert.equal(await item(0).innerText(), before);
    // Typed and saved at once: the file has it.
    await typeOver(page, "in the file");
    const [saved] = await Promise.all([
      page.waitForEvent("download"),
      page.locator("#btnSaveTop").click(),
    ]);
    assert.match((await readDownload(saved)).toString("utf8"), /in the file/);
    assert.deepEqual(errors, []);
  });

  test(name + " a diagram too large for the editing tools opens with a clear read-only message", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    const big = largeDrawio();
    assert.ok(big.length > 700_000);
    await page.locator("#fileInput").setInputFiles({
      name: "big.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: big,
    });
    for (const [lang, words] of [["en", /too large to edit here/], ["ar", /أكبر من أن يُحرَّر/]] as const) {
      await setLang(page, lang);
      await page.locator("#rosoomViewOnlyBanner").waitFor();
      assert.match(await page.locator("#rosoomViewOnlyBanner").innerText(), words);
    }
    // The diagram itself is on screen, and nothing offers to edit it.
    await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor();
    for (const id of ["rosoomAddRect", "rosoomUndo", "rosoomDelete", "rosoomEditText"]) {
      assert.ok(await page.locator("#" + id).isDisabled(), id + " must be off");
    }
    // The keys of Undo and Redo stay with the browser.
    await watchStepKeys(page);
    await page.locator("#pdfViewport").focus();
    for (const keys of ["Control+z", "Control+y"]) await pressStep(page, keys, false);
    const [copy] = await Promise.all([
      page.waitForEvent("download"),
      page.locator("#btnSaveTop").click(),
    ]);
    assert.ok((await readDownload(copy)).length > 100_000);
    // A document that fits does not keep the message.
    await closeDoc(page);
    await page.locator("#fileInput").setInputFiles({
      name: "ports.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: portsDrawio,
    });
    await page.locator('#rosoomEditor[data-rosoom-nodes="2"]').waitFor();
    assert.ok(await page.locator("#rosoomViewOnlyBanner").isHidden());
    assert.deepEqual(errors, []);
  });

  test(name + " a diagram that cannot be edited says why, and a hidden label is told, in both languages", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    const open = (cells: string) => page.locator("#fileInput").setInputFiles({
      name: "groups.drawio", mimeType: "application/vnd.jgraph.mxfile",
      buffer: Buffer.from(`<mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>${cells}</root></mxGraphModel>`, "utf8"),
    });
    const box = (id: string, parent: string, style = "") =>
      `<mxCell id="${id}" value="${id}" style="${style}" vertex="1" parent="${parent}"><mxGeometry x="40" y="40" width="120" height="60" as="geometry"/></mxCell>`;
    const told = async (banner: string, words: Record<string, RegExp>) => {
      for (const [lang, text] of Object.entries(words)) {
        await setLang(page, lang);
        await page.locator(banner).waitFor();
        assert.match(await page.locator(banner).innerText(), text);
      }
    };

    await open(box("a", "1", `myKey=${"x".repeat(5000)};`));
    await told("#rosoomViewOnlyBanner", {
      en: /viewing only\. The style of a shape is too long\. You can still save a copy/,
      ar: /للعرض فقط\. نمط أحد الأشكال أطول من اللازم\. ما زال/,
    });
    assert.ok(await page.locator("#rosoomReadOnlySvgBanner").isHidden(), "it is no SVG");
    assert.ok(await page.locator("#rosoomHiddenLabelBanner").isHidden());
    assert.ok(await page.locator("#rosoomAddRect").isDisabled());
    await closeDoc(page);

    // A group without a size: its label is not shown, and it cannot get one here.
    await open('<mxCell id="g" value="Bare" style="group;transparentBounds=1;" vertex="1" parent="1"><mxGeometry as="geometry"/></mxCell>'
      + box("inside", "g"));
    await told("#rosoomHiddenLabelBanner", {
      en: /label of a group is not shown here\. It stays in the file, also when you save it/,
      ar: /لا تظهر هنا تسمية إحدى المجموعات\. تبقى في الملف حتى بعد حفظه/,
    });
    assert.ok(await page.locator("#rosoomViewOnlyBanner").isHidden());
    await closeDoc(page);

    // A group with a size and no label can be selected and moved, not typed in.
    await open('<mxCell id="g" value="" style="group;" vertex="1" parent="1"><mxGeometry x="20" y="20" width="300" height="200" as="geometry"/></mxCell>'
      + box("inside", "g"));
    await page.locator('#rosoomEditor[data-rosoom-nodes="2"]').waitFor();
    assert.ok(await page.locator("#rosoomHiddenLabelBanner").isHidden());
    const items = page.locator('#rosoomOutlineList [data-target-kind="node"] button');
    await items.filter({ hasText: "inside" }).click();
    await page.locator("#rosoomEditText:enabled").waitFor();
    await items.filter({ hasNotText: "inside" }).click();
    await page.locator("#rosoomEditText:disabled").waitFor();
    await page.locator("#rosoomNudgeRight:enabled").waitFor();
    assert.deepEqual(errors, []);
  });

  test(name + " digits 1 to 5 typed in a label keep the open diagram", async t => {
    const { page, open } = await openPorts(t);
    await openText(page);
    await digitsKeepTheFile(page, "#sceneText", "ports.drawio", open);
    assert.match(await page.locator("#sceneText").inputValue(), /12345/);
  });

  test(name + " digits 1 to 5 pressed on the diagram, its list and its buttons keep it open", async t => {
    const { page, open } = await openPorts(t);
    for (const place of ["#pdfViewport", "#rosoomOutlineList button", "#rosoomAddRect"]) {
      await digitsKeepTheFile(page, place, "ports.drawio", open);
    }
  });

  test(name + " a long file name in the top bar is cut at its end and keeps its extension, in both languages", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    for (const [file, extension] of [
      ["Northern region customer request for vendor services and storage yard, final-dark.drawio", ".drawio"],
      ["طلب خدمات الموردين لساحة التخزين في المنطقة الشمالية النسخة النهائية المعتمدة من الإدارة.drawio", ""],
    ] as const) {
      await page.locator("#fileInput").setInputFiles({
        name: file, mimeType: "application/vnd.jgraph.mxfile", buffer: portsDrawio,
      });
      await page.locator('#rosoomEditor[data-rosoom-nodes="2"]').waitFor();
      await titleKeepsItsStart(page, file, extension);
      await closeDoc(page);
    }
    assert.deepEqual(errors, []);
  });

  test(name + " a long name in the diagram's list is cut at its end, in both languages", async t => {
    const { page, errors } = await openPorts(t);
    await longNamesKeepTheirStart(page, '#rosoomOutlineList [data-target-kind="node"] button');
    assert.deepEqual(errors, []);
  });

  test(name + " a label is typed on the diagram itself: live, one undo step, by mouse, keys, touch and input method", async t => {
    const { page, errors } = await openPorts(t);
    const box = "#rosoomSelectionOverlay";
    const item = (i: number) =>
      page.locator('#rosoomOutlineList [data-target-kind="node"]').nth(i).locator("button");
    const text = page.locator("#sceneText");
    const old = await item(0).innerText();
    // The label has no field in the editor's bars and panels, neither now nor while it is
    // typed: only the look of an object is chosen there (its text size is a number), and a file.
    // The fields for the look do not hold the label either.
    const look = ["shapeTextColor", "shapeFill", "shapeOutline", "shapeLineWidth", "shapeSize"];
    const noFieldForTheLabel = async (label: string) => {
      assert.ok(label.trim());
      assert.deepEqual(await page.locator("#rosoomEditor").evaluate((editor, { look, label }) =>
        [...editor.querySelectorAll('input:not([type=file]), textarea, [contenteditable], [role="textbox"]')]
          .filter(el => !look.includes(el.id)
            || ((el as HTMLInputElement).value ?? el.textContent ?? "").includes(label))
          .map(el => el.outerHTML), { look, label }), []);
    };
    await noFieldForTheLabel(old);
    await page.locator(box).waitFor();

    // A double-click puts the caret in the label, where the label is.
    const at = (await page.locator(box).boundingBox())!;
    const middle = [at.x + at.width / 2, at.y + at.height / 2] as const;
    await page.mouse.dblclick(...middle);
    await page.locator("#sceneText:focus").waitFor();
    assert.equal(await text.inputValue(), old);
    await textIsOver(page, box);
    await noFieldForTheLabel(old);
    assert.ok((await text.getAttribute("aria-label"))?.trim());

    // The document follows every letter, before anything is confirmed.
    await page.keyboard.press("End");
    await page.keyboard.type(" live");
    await item(0).getByText("live").waitFor();
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
    assert.ok(await text.evaluate(el => el === document.activeElement), "typing goes on");
    await noFieldForTheLabel("live");
    // Shift+Enter starts a line, Enter finishes and leaves the shape selected.
    await page.keyboard.press("Shift+Enter");
    await page.keyboard.type("two");
    assert.match(await text.inputValue(), /live\ntwo$/);
    await fieldHasTheEngineFonts(page);
    await textStaysInSight(page, box, 0.2, () => page.keyboard.press("Enter"));
    await page.locator("#pdfViewport:focus").waitFor();
    await page.locator(box).waitFor();
    await item(0).getByText("two").waitFor();
    // All of it is one step.
    await page.locator("#rosoomUndo:enabled").click();
    await item(0).filter({ hasNotText: "live" }).waitFor();
    assert.equal(await item(0).innerText(), old);

    // Escape keeps what was typed.
    await openText(page);
    await page.keyboard.type("+");
    await page.keyboard.press("Escape");
    await text.waitFor({ state: "hidden" });
    await item(0).getByText("+").waitFor();

    // A composed word reaches the document once it is finished.
    await openText(page);
    const compose = (type: string, value: string) => text.evaluate((el, [kind, now]) => {
      (el as HTMLTextAreaElement).value = now!;
      el.dispatchEvent(kind === "input"
        ? new InputEvent("input", { bubbles: true, isComposing: true })
        : new CompositionEvent(kind!, { bubbles: true, data: now }));
    }, [type, value]);
    await compose("compositionstart", "");
    await compose("input", "مرح");
    await page.waitForTimeout(300);
    assert.equal(await text.inputValue(), "مرح", "the shell leaves the word alone");
    assert.doesNotMatch(await item(0).innerText(), /مرح/);
    await compose("compositionend", "مرحبا");
    await item(0).getByText("مرحبا").waitFor();
    assert.equal(await text.getAttribute("dir"), "rtl");
    // A click on the empty page finishes too.
    const canvas = (await page.locator("#engineCanvas").boundingBox())!;
    await page.mouse.click(canvas.x + canvas.width - 8, canvas.y + canvas.height - 8);
    await text.waitFor({ state: "hidden" });

    // A tap on the selected shape opens its text; the button does the same.
    await item(0).click();
    await page.locator(box).waitFor();
    await tap(page, box);
    await page.locator("#sceneText:focus").waitFor();
    await page.keyboard.press("Escape");
    await page.locator("#rosoomEditText").click();
    await page.locator("#sceneText:focus").waitFor();

    // Opened from the list with F2, the caret goes back to the entry it came from.
    await item(0).press("F2");
    await page.locator("#sceneText:focus").waitFor();
    await page.keyboard.press("Escape");
    await page.locator('#rosoomOutlineList [data-target-kind="node"] button:focus').getByText("مرحبا").waitFor();
    // Also when the list is made anew because the name has changed.
    await item(0).press("F2");
    await page.locator("#sceneText:focus").waitFor();
    await page.keyboard.type("!");
    await page.keyboard.press("Enter");
    await page.locator('#rosoomOutlineList [data-target-kind="node"] button:focus').getByText("!").waitFor();

    // A connector is typed on its line, from the list with F2.
    await page.locator('#rosoomOutlineList [data-target-kind="edge"] button').first().press("F2");
    await page.locator("#sceneText:focus").waitFor();
    await page.locator('.scene-text[style*="opacity: 1"]').waitFor();
    await text.fill("on the line");
    // Saved while the caret is still in it.
    const [saved] = await Promise.all([
      page.waitForEvent("download"),
      page.locator("#btnSaveTop").click(),
    ]);
    assert.match((await readDownload(saved)).toString("utf8"), /on the line/);
    assert.deepEqual(errors, []);
  });

  test(name + " a diagram closed right after typing asks, and keeps or drops the text as told", async t => {
    const { page, errors, load } = await openPorts(t);
    await closingAsksAboutTypedText(page, load);
    assert.deepEqual(errors, []);
  });

  test(name + " a diagram saved after Stay, while its text was on its way, is not marked unsaved", async t => {
    const { page, errors, load } = await openPorts(t);
    await slowTextIsSavedAfterStay(page, load, false);
    await page.keyboard.press("Escape");
    await slowTextIsSavedAfterStay(page, load, true);
    assert.deepEqual(errors, []);
  });

  test(name + " a label whose worker breaks before it is confirmed is sent again and saved", async t => {
    const { page, errors, load } = await openPorts(t);
    await typedTextOutlivesAFault(page, load, '#rosoomOutlineList [data-target-kind="node"] button');
    assert.deepEqual(errors, []);
  });

  test(name + " a word composed in a label while another node is pressed stays in its own label", async t => {
    const { page, errors } = await openPorts(t);
    await aWordFinishedLateStaysInItsText(
      page, '#rosoomOutlineList [data-target-kind="node"] button', "#rosoomSelectionOverlay");
    assert.deepEqual(errors, []);
  });

  test(name + " a refused label that comes back to its node is not changed by keys meant for another one", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    await page.locator("#fileInput").setInputFiles({
      name: "full.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: nearlyFullDrawio(),
    });
    const list = '#rosoomOutlineList [data-target-kind="node"] button';
    await page.locator(list).nth(2).waitFor();
    await keysLeaveAReturnedTextAlone(page, {
      list,
      box: "#rosoomSelectionOverlay",
      at: ["data-node-x", "data-node-y"],
      remove: "#rosoomDelete",
      others: ["#rosoomConnectBtn"],
      tooMuch: first => first + "\n" + "w".repeat(4000),
    });
    // Connect was pressed while nobody had chosen the item: no connector begins there.
    const connect = async (i: number) => {
      await page.locator(list).nth(i).click();
      await page.waitForFunction(
        ([sel, i]) => document.querySelectorAll(sel as string)[i as number]?.getAttribute("aria-pressed") === "true",
        [list, i] as const);
      await page.locator("#rosoomConnectBtn").click();
      await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
    };
    await connect(1);
    assert.equal(await page.locator("#rosoomEditor").getAttribute("data-rosoom-edges"), "0");
    await connect(2);
    await page.locator('#rosoomEditor[data-rosoom-edges="1"]').waitFor();
    assert.deepEqual(errors, []);
  });

  test(name + " the frame of a shape moves, resizes and turns it while its text is typed, in both languages", async t => {
    const { page, errors } = await openPorts(t);
    await theFrameMovesTheShapeWhileTyping(page, SCENE);
    assert.deepEqual(errors, []);
  });

  test(name + " a shape dragged by its frame loses no letter: touch, input method, slow worker, one line", async t => {
    const { page, errors } = await openPorts(t);
    await page.locator("#rosoomAddText").click();
    await page.locator(SCENE.list).nth(2).waitFor();
    await theFrameLosesNoLetter(page, SCENE, 2);
    assert.deepEqual(errors, []);
  });

  test(name + " a right-click on the frame of a text neither ends the typing nor moves the shape", async t => {
    const { page, errors } = await openPorts(t);
    await theFrameTakesOnlyTheMainButton(page, SCENE);
    assert.deepEqual(errors, []);
  });

  test(name + " a shape beside or on top of the selected one is reached through its frame: mouse, finger, turned", async t => {
    const { page, errors } = await openPorts(t);
    await theFrameGivesWayToOtherShapes(page, SCENE, "#rosoomAddRect");
    assert.deepEqual(errors, []);
  });

  test(name + " a connector and the ports are reached through the frame of the selected shape", async t => {
    const { page, errors } = await openPorts(t);
    const box = "#rosoomSelectionOverlay";
    await page.locator(box).waitFor();
    const names = await page.locator(SCENE.list + " bdi").allTextContents();
    const place = async () => [await num(page, box, "data-node-x"), await num(page, box, "data-node-y")];
    const was = await place();
    await page.locator("#engineCanvas").evaluate(el => el.scrollIntoView({ block: "center" }));
    // Where the connector leaves the box, beside the handle in the middle of that side.
    const at = (await page.locator(box).boundingBox())!;
    const [x, y] = [at.x + at.width + 4, at.y + at.height / 2 + 9];
    assert.ok(await page.evaluate(([x, y]) => document.elementFromPoint(x!, y!)!.hasAttribute("data-edge"), [x, y]));
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x + 40, y + 30, { steps: 4 });
    await page.mouse.up();
    const line = page.locator('#rosoomOutlineList [data-target-kind="edge"] button').first();
    await page.waitForFunction(() => document.querySelector('#rosoomOutlineList [data-target-kind="edge"] button')?.getAttribute("aria-pressed") === "true");
    // The next letter is for the connector, and nothing has moved.
    await page.locator("#pdfViewport:focus").waitFor();
    await page.keyboard.type("n");
    await page.keyboard.press("Escape");
    await line.getByText("n", { exact: true }).waitFor();
    assert.deepEqual(await page.locator(SCENE.list + " bdi").allTextContents(), names);
    // A finger takes hold of the end that is near and puts it beside the shape. A tap opens
    // the text of the connector.
    const text = page.locator("#sceneText");
    await text.waitFor({ state: "hidden" });
    const start = '#rosoomLine [data-line-part="start"]';
    await page.locator(start + '[data-look="attached"]').waitFor();
    const rev = await revision(page);
    await finger(page, [x, y], 40);
    await page.locator(`#rosoomLine[data-line-rev="${rev + 1}"] [data-line-part="start"][data-look="free"]`).waitFor();
    await isAt(page, rev + 1);
    // It is where the finger let go, at the nearest place of the grid, in one step.
    const put = (await page.locator(start).boundingBox())!;
    const off = [put.x + put.width / 2 - x - 40, put.y + put.height / 2 - y - 40];
    assert.ok(off.every(by => Math.abs(by) <= 6), `${off} from the finger`);
    assert.equal(await revision(page), rev + 1);
    assert.ok(await text.isHidden());
    await page.locator("#rosoomUndo:enabled").click();
    await page.locator(start + '[data-look="attached"]').waitFor();
    await finger(page, [x, y]);
    await page.locator("#sceneText:focus").waitFor();
    assert.equal(await text.inputValue(), "n");
    await page.keyboard.press("Escape");
    await page.locator(SCENE.list).first().click();
    await page.locator(box).waitFor();
    assert.deepEqual(await place(), was);
    // Each port is on top of the frame.
    for (const port of ["North", "South", "East", "West"]) {
      const on = await page.locator("#rosoomPort" + port).evaluate(el => {
        const r = el.getBoundingClientRect();
        return document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)?.id;
      });
      assert.equal(on, "rosoomPort" + port);
    }
    assert.deepEqual(errors, []);
  });

  test(name + " the diagram keeps its size and place after typing: Escape, Save, a click, another window, zoom", async t => {
    const { page, errors } = await openPorts(t);
    await page.setViewportSize({ width: 1440, height: 900 });
    const sized = () => page.locator("#engineCanvas").evaluate((el: HTMLCanvasElement) =>
      [el.clientWidth, el.clientHeight].map(css => Math.round(css * devicePixelRatio)));
    await thePictureKeepsItsSize(page, SCENE, [0.5, 0.9], sized,
      () => page.locator("#rosoomZoomLevel").selectOption("50"));
    assert.deepEqual(errors, []);
  });

  test(name + " typed text stays in sight in a diagram when the engine is late, in both languages", async t => {
    const { page, errors } = await openPorts(t);
    await aTextEnteredAgainIsNotShownWhereItWas(page, SCENE);
    await typedTextStaysWhenTheEngineIsLate(page, SCENE);
    assert.deepEqual(errors, []);
  });

  test(name + " the wheel over the frame of a shape scrolls and zooms the diagram", async t => {
    const { page, errors } = await openPorts(t);
    await theWheelWorksOverTheFrame(page, SCENE);
    assert.deepEqual(errors, []);
  });

  test(name + " a text box on a card is moved by its frame and the card stays: mouse, finger, typing, turned", async t => {
    const { page, errors } = await openPorts(t);
    await theFrameHoldsATextOnACard(page, SCENE, "#rosoomAddRect");
    assert.deepEqual(errors, []);
  });

  test(name + " a refused text moves with its shape", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    await page.locator("#fileInput").setInputFiles({
      name: "full.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: nearlyFullDrawio(),
    });
    await page.locator(SCENE.list).nth(2).waitFor();
    await aRefusedTextMovesWithItsShape(page, SCENE, "w".repeat(4000));
    assert.deepEqual(errors, []);
  });
}
