/**
 * Diagrams that are edited and saved: closing, what a file loses, lists, colors on dark pages,
 * undo, and the look of shapes, connectors and labels. In all three engines.
 *
 * A file of its own next to scene.spec.ts, so that each has its time.
 */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { chromium, firefox, webkit, type Page } from "playwright";
import { auditIcons } from "./icons.ts";
import {
  boldHasMoreInk, dragBy, holdWorker, finger, num, openText, theCaretStaysInAList, theKeysUndoAndRedo, pressStep, watchStepKeys,
  typeOver, waitNum,
} from "./scene-kit.ts";
import {
  portsDrawio, INERT_REMOTE_SVG, boldDrawio, hugeDrawio, serve, openApp, setLang, closeDoc, readDownload, SCENE, portsOpener, EDGE,
  WORDS, diagramRev, isDiagramRev, holds, paint, typeWidth,
} from "./diagram-kit.ts";

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();
  const openPorts = portsOpener(engine);

  test(name + " an edited diagram asks before it is closed or replaced; a key on a selected node types its label", async t => {
    const { page, open } = await openPorts(t);
    const dialog = page.getByRole("alertdialog", { name: /unsaved edits/i });
    const stay = dialog.getByRole("button", { name: "Stay on current file", exact: true });
    const label = page.locator("#sceneText");
    // A key pressed on the canvas with a node selected starts its label, as in PowerPoint.
    await page.locator("#pdfViewport").focus();
    await page.keyboard.press("7");
    await page.locator("#sceneText:focus").waitFor();
    assert.equal(await label.inputValue(), "7");
    await page.keyboard.type("ب");
    assert.equal(await label.inputValue(), "7ب");
    // Typed text counts as an edit, sent or not.
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
    await page.locator("#btnCloseDoc").click();
    await dialog.waitFor();
    await stay.click();
    await dialog.waitFor({ state: "hidden" });
    await page.locator(open).waitFor();

    // An edit made with a button.
    await page.locator("#rosoomAddRect").click();
    const edited = '#rosoomEditor[data-rosoom-nodes="3"]';
    await page.locator(edited).waitFor();
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
    // Opening another file asks first and keeps the edited diagram when told to.
    await page.locator("#fileInput").setInputFiles({
      name: "ports.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: portsDrawio,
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

    // Saved as a diagram, it closes without asking.
    await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    await page.locator("#modeChip:not(.dirty)").waitFor({ state: "attached" });
    await closeDoc(page);
  });

  test(name + " a bold label has more ink than a regular one, in Latin and Arabic", async t => {
    const { page, errors } = await openPorts(t);
    await page.locator("#fileInput").setInputFiles({
      name: "bold.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: boldDrawio(),
    });
    await page.locator('#rosoomEditor[data-rosoom-nodes="4"]').waitFor();
    await boldHasMoreInk(page, SCENE.list, SCENE.box);
    assert.deepEqual(errors, []);
  });

  test(name + " a diagram opened over another shows nothing of the old one, and never its page without the text", async t => {
    const { page, errors } = await openPorts(t);
    // What is on the canvas in each frame of the screen, from when the new shapes are listed.
    await page.evaluate(() => {
      const canvas = () => document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
      const old = canvas().toDataURL();
      const state = Object.assign(window as unknown as { __seen: Array<"old" | "empty" | number> }, { __seen: [] });
      const look = () => {
        requestAnimationFrame(look);
        if (!document.querySelector('#rosoomEditor[data-rosoom-nodes="4"]') || state.__seen.length >= 600) return;
        const c = canvas();
        const { data } = c.getContext("2d")!.getImageData(0, 0, c.width, c.height);
        let [solid, letters] = [0, 0];
        for (let p = 0; p < data.length; p += 4) {
          if (data[p + 3]! > 0) solid += 1;
          if (data[p + 3]! > 200 && data[p]! > 150 && data[p + 1]! < 90 && data[p + 2]! < 90) letters += 1;
        }
        state.__seen.push(solid === 0 ? "empty" : c.toDataURL() === old ? "old" : letters);
      };
      look();
    });
    await page.locator("#fileInput").setInputFiles({
      name: "bold.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: boldDrawio("#D00000"),
    });
    // Nobody touches the page, and the text comes by itself.
    await page.waitForFunction(() => {
      const last = (window as unknown as { __seen: Array<string | number> }).__seen.slice(-20);
      return last.length === 20 && last.every(seen => seen === last[0] && typeof seen === "number");
    });
    const seen = await page.evaluate(() => (window as unknown as { __seen: Array<"old" | "empty" | number> }).__seen);
    const all = seen.at(-1) as number;
    const told = `${seen.filter(s => s === "empty").length} empty of ${seen.length}, then ${[...new Set(seen)].join(", ")}`;
    console.log(`${name}: the canvas after the new shapes were listed: ${told}`);
    assert.ok(all > 200, "the text is drawn: " + told);
    assert.ok(!seen.includes("old"), told);
    assert.ok(seen.every(s => typeof s !== "number" || s > all * 0.9), told);
    assert.deepEqual(errors, []);
  });

  test(name + " Rosoom keeps the workspace transparent and the file background intact", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    for (const fallback of [false, true]) {
      const { page, context } = await openApp(browser, origin, fallback);
      await setLang(page, fallback ? "ar" : "en");
      await page.setViewportSize(fallback ? {width: 390, height: 844} : {width: 1024, height: 700});
      if (await page.locator("html").getAttribute("data-theme") !== "dark") await page.locator("#themeToggle").click();
      const canvas = page.locator("#engineCanvas");
      for (const color of ["#1C1F24", "#FFFFFF", ""]) {
        const bg = color ? `background="${color}"` : "";
        const source = Buffer.from(`<mxfile><diagram name="Page"><mxGraphModel pageWidth="280" pageHeight="180" ${bg}>
          <root><mxCell id="0"/><mxCell id="1" parent="0"/>
          <mxCell id="n" vertex="1" parent="1" style="fillColor=#119988;"><mxGeometry x="12" y="12" width="30" height="20" as="geometry"/></mxCell>
          </root></mxGraphModel></diagram></mxfile>`);
        await page.locator("#fileInput").setInputFiles({name:"page.drawio", mimeType:"application/vnd.jgraph.mxfile", buffer:source});
        await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor();
        await page.locator("#rosoomFitPage").click();
        const expected = color === "#1C1F24" ? [28,31,36,255] : [255,255,255,255];
        const checkPage = async () => {
          await page.waitForFunction(expected => {
            const c = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
            const ctx = c.getContext("2d")!;
            const center = ctx.getImageData(c.width >> 1, c.height >> 1, 1, 1).data;
            return expected.every((v,i) => center[i] === v) &&
              [[0,0],[c.width-1,0],[0,c.height-1],[c.width-1,c.height-1]]
                .every(([x,y]) => ctx.getImageData(x,y,1,1).data[3] === 0);
          }, expected);
          assert.equal(await canvas.evaluate(c => getComputedStyle(c).backgroundColor), "rgba(0, 0, 0, 0)");
        };
        await checkPage();
        // Shrinking the page must erase the previous frame, including on the bitmap path.
        await page.locator("#rosoomZoomLevel").selectOption("50");
        await page.waitForFunction(() => {
          const c = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
          const row = c.getContext("2d")!.getImageData(0, c.height >> 1, c.width, 1).data;
          let width = 0;
          for (let i = 3; i < row.length; i += 4) if (row[i]) width++;
          return Math.abs(width * c.clientWidth / c.width - 140) < 3;
        });
        await checkPage();
        const stage = page.locator("#pdfViewport");
        const backdrop = () => stage.evaluate(el => getComputedStyle(el).backgroundColor);
        const dark = await backdrop();
        await page.locator("#themeToggle").click();
        await page.locator('html[data-theme="light"]').waitFor();
        assert.notEqual(await backdrop(), dark);
        await checkPage();
        await page.locator("#themeToggle").click();
        await page.locator('html[data-theme="dark"]').waitFor();
        await page.emulateMedia({media:"print"});
        assert.equal(await stage.evaluate(el => getComputedStyle(el).backgroundImage), "none");
        await checkPage();
        await page.emulateMedia({media:"screen"});
        const download = async (id: string) => {
          const [file] = await Promise.all([page.waitForEvent("download"), page.locator(id).click()]);
          return readDownload(file);
        };
        assert.deepEqual(await download("#btnSaveTop"), source);
        if (color) assert.ok((await download("#rosoomExportSvg")).toString().toUpperCase().includes(color));
        await closeDoc(page);
      }
      await context.close();
    }
  });

  test(name + " the caret stays with its letters when a list gets other numbers or loses a bullet, in both languages", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, context, errors } = await openApp(browser, origin);
    const open = async (file: string | Buffer) => {
      const label = String(file).replaceAll("<", "&lt;").replaceAll(">", "&gt;");
      const source = `<mxfile><diagram name="List"><mxGraphModel pageWidth="400" pageHeight="260">
        <root><mxCell id="0"/><mxCell id="1" parent="0"/>
        <mxCell id="n" value="${label}" vertex="1" parent="1" style="html=1;fontSize=16;"><mxGeometry x="20" y="20" width="360" height="200" as="geometry"/></mxCell>
        </root></mxGraphModel></diagram></mxfile>`;
      if (await page.locator("#rosoomEditor[data-rosoom-nodes]").isVisible()) await closeDoc(page);
      await page.locator("#fileInput").setInputFiles({
        name: "list.drawio", mimeType: "application/vnd.jgraph.mxfile",
        buffer: typeof file === "string" ? Buffer.from(source) : file,
      });
      await page.locator('#rosoomEditor[data-rosoom-nodes="1"]').waitFor();
      await page.locator('#rosoomOutlineList [data-target-kind="node"] button').first().click();
      await page.locator("#rosoomEditText:enabled").waitFor();
    };
    const save = async () => {
      const [download] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
      const file = await readDownload(download);
      await page.locator("#modeChip:not(.dirty)").waitFor({ state: "attached" });
      return { file, markup: file.toString("utf8").replaceAll("&lt;", "<").replaceAll("&gt;", ">") };
    };
    for (const [lang, rows, words] of [
      ["en", ["One", "Two", "Three", "Four"], ["My ", " more", "ルート"]],
      ["ar", ["واحد", "اثنان", "ثلاثة", "أربعة"], ["رقم ", " أيضًا", "مرحبا"]],
    ] as const) {
      await setLang(page, lang);
      await theCaretStaysInAList(page, open, save, rows, words);
      await closeDoc(page);
    }
    assert.deepEqual(errors, []);
    await context.close();
  });

  test(name + " a diagram whose text lost formatting to an edit is saved only after a yes, asked again only for another label, in both languages", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, context, errors } = await openApp(browser, origin);
    let downloads = 0;
    page.on("download", () => downloads++);
    const asked: string[] = [];
    let answer = false;
    page.on("dialog", dialog => {
      asked.push(dialog.message());
      return answer ? dialog.accept() : dialog.dismiss();
    });
    const save = async () => {
      const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
      const saved = (await readDownload(file)).toString("utf8");
      await page.locator("#modeChip:not(.dirty)").waitFor({ state: "attached" });
      return saved;
    };
    for (const [lang, first, second, said] of [
      ["en", "To do", "One", /• Part of the formatting of the text you edited/],
      ["ar", "المهام", "واحد", /• جزء من تنسيق النص الذي عدّلته/],
    ] as const) {
      await setLang(page, lang);
      const label = `&lt;b&gt;${first}&lt;/b&gt;&lt;hr&gt;${second}`;
      await page.locator("#fileInput").setInputFiles({
        name: "line.drawio", mimeType: "application/vnd.jgraph.mxfile",
        buffer: Buffer.from(`<mxfile><diagram name="Line"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>
          <mxCell id="n" value="${label}" vertex="1" parent="1" style="html=1;"><mxGeometry x="40" y="40" width="200" height="100" as="geometry"/></mxCell>
          <mxCell id="m" value="${label}" vertex="1" parent="1" style="html=1;"><mxGeometry x="40" y="180" width="200" height="100" as="geometry"/></mxCell>
          </root></mxGraphModel></diagram></mxfile>`),
      });
      await page.locator('#rosoomEditor[data-rosoom-nodes="2"]').waitFor();
      const choose = async (i: number) => {
        await page.locator(SCENE.list).nth(i).click();
        await page.waitForFunction(
          ([list, i]) => document.querySelectorAll(list as string)[i as number]?.getAttribute("aria-pressed") === "true",
          [SCENE.list, i] as const);
        await page.locator("#rosoomEditText:enabled").waitFor();
      };
      await choose(0);
      asked.length = 0;
      answer = false;
      // An edit that keeps the line is saved without a question.
      assert.equal(await (await openText(page)).inputValue(), `${first}\n${second}`);
      await page.keyboard.type("!");
      await page.keyboard.press("Escape");
      assert.match(await save(), /&lt;hr/);
      assert.deepEqual(asked, []);
      // As one row the label has no place for it.
      await typeOver(page, `${first} ${second}`);
      await page.keyboard.press("Escape");
      downloads = 0;
      await Promise.all([page.waitForEvent("dialog"), page.locator("#btnSaveTop").click()]);
      assert.equal(asked.length, 1);
      assert.match(asked[0]!, said);
      // The diagram is still open and can be edited.
      await openText(page);
      await page.keyboard.type("?");
      await page.keyboard.press("Escape");
      assert.equal(downloads, 0, "a no saves nothing");
      answer = true;
      const saved = await save();
      assert.equal(asked.length, 2);
      assert.equal(saved.split("&lt;hr").length - 1, 1, "only the other label has its line");
      // What was agreed to is not asked again, also after more typing in that label.
      await save();
      await openText(page);
      await page.keyboard.type("?");
      await page.keyboard.press("Escape");
      await save();
      assert.equal(asked.length, 2);
      // Another label is.
      await choose(1);
      await typeOver(page, `${first} ${second}`);
      await page.keyboard.press("Escape");
      assert.doesNotMatch(await save(), /&lt;hr/);
      assert.equal(asked.length, 3);
      assert.match(asked[2]!, said);
      // Not in another language either, and not with an empty list when it is taken back.
      await setLang(page, lang === "en" ? "ar" : "en");
      await save();
      await page.locator("#rosoomUndo:enabled").click();
      assert.match(await save(), /&lt;hr/);
      await setLang(page, lang);
      assert.equal(asked.length, 3);
      // The file had the line again, so this is new. The box takes it along.
      await choose(1);
      await typeOver(page, `${first} ${second}`);
      await page.keyboard.press("Escape");
      await save();
      assert.equal(asked.length, 4);
      await page.locator("#rosoomDelete:enabled").click();
      await page.locator('#rosoomEditor[data-rosoom-nodes="1"]').waitFor();
      await save();
      assert.equal(asked.length, 4);
      await closeDoc(page);
    }
    assert.deepEqual(errors, []);
    await context.close();
  });

  test(name + " a diagram edited while a save asks what it loses is not saved without the question", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, context, errors } = await openApp(browser, origin);
    const asked: string[] = [];
    page.on("dialog", dialog => {
      asked.push(dialog.message());
      return dialog.accept();
    });
    await page.locator("#fileInput").setInputFiles({
      name: "line.drawio", mimeType: "application/vnd.jgraph.mxfile",
      buffer: Buffer.from(`<mxfile><diagram name="Line"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>
        <mxCell id="n" value="&lt;b&gt;To do&lt;/b&gt;&lt;hr&gt;One" vertex="1" parent="1" style="html=1;"><mxGeometry x="40" y="40" width="200" height="100" as="geometry"/></mxCell>
        </root></mxGraphModel></diagram></mxfile>`),
    });
    await page.locator('#rosoomEditor[data-rosoom-nodes="1"]').waitFor();
    await page.locator(SCENE.list).first().click();
    await page.locator("#rosoomEditText:enabled").waitFor();
    // This edit loses nothing and stays, so the diagram is not the opened file after Undo:
    // that one would be written at once, without asking the worker.
    await openText(page);
    await page.keyboard.type("!");
    await page.keyboard.press("Escape");
    await typeOver(page, "To do One!");
    await page.keyboard.press("Escape");
    await page.locator("#rosoomUndo:enabled").click();
    await page.locator("#rosoomRedo:enabled").waitFor();
    let downloads = 0;
    page.on("download", () => downloads++);
    // Save, then the rows are one again before the worker answers.
    const release = await holdWorker(page);
    await page.locator("#btnSaveTop").click();
    await page.locator("#rosoomRedo:enabled").click();
    assert.deepEqual(asked, []);
    assert.equal(downloads, 0, "the save waits for the worker");
    const [file] = await Promise.all([page.waitForEvent("download"), release()]);
    assert.doesNotMatch((await readDownload(file)).toString("utf8"), /&lt;hr/, "the edit is in the file");
    assert.equal(asked.length, 1, "asked once, before the file is written");
    assert.match(asked[0]!, /• Part of the formatting of the text you edited/);
    assert.deepEqual(errors, []);
    await context.close();
  });

  test(name + " a save followed by an edit and a picture gives both files, or says which one is missing, in both languages", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, context, errors } = await openApp(browser, origin);
    const files: string[] = [];
    page.on("download", file => files.push(file.suggestedFilename().replace(/^.*\./, "")));
    const come = async (n: number) => {
      for (let i = 0; i < 200 && files.length < n; i++) await page.waitForTimeout(50);
      assert.equal(files.length, n, files.join());
    };
    for (const lang of ["en", "ar"] as const) {
      const s = JSON.parse(readFileSync(new URL("../../crates/maktab-web/locales/" + lang + ".json", import.meta.url), "utf8"));
      await setLang(page, lang);
      await page.locator("#fileInput").setInputFiles({
        name: "one.drawio", mimeType: "application/vnd.jgraph.mxfile",
        buffer: Buffer.from(`<mxfile><diagram name="One"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>
          <mxCell id="n" value="One" vertex="1" parent="1"><mxGeometry x="40" y="40" width="200" height="100" as="geometry"/></mxCell>
          </root></mxGraphModel></diagram></mxfile>`),
      });
      await page.locator('#rosoomEditor[data-rosoom-nodes="1"]').waitFor();
      await page.locator(SCENE.list).first().click();
      // Two edits. One stays when the other is undone, so the diagram is never the opened
      // file, which would be written without the worker.
      for (const letter of ["!", "?"]) {
        const before = Number(await page.locator("#enginePanel").getAttribute("data-engine-rev"));
        await openText(page);
        await page.keyboard.type(letter);
        await page.keyboard.press("Escape");
        await page.waitForFunction(
          rev => Number(document.querySelector("#enginePanel")!.getAttribute("data-engine-rev")) > rev, before);
      }
      const undo = page.locator("#rosoomUndo:enabled"), redo = page.locator("#rosoomRedo:enabled");
      await undo.waitFor();

      // The question about the save is on its way when the edit comes, then the picture.
      files.length = 0;
      let release = await holdWorker(page);
      await page.locator("#btnSaveTop").click();
      await undo.click();
      await page.locator("#rosoomExportSvg").click();
      assert.deepEqual(files, [], "both wait");
      await release();
      await come(2);
      assert.deepEqual(files, ["drawio", "svg"], "in the order they were asked for");

      // The save waits for an edit, and so does the picture.
      files.length = 0;
      await redo.waitFor();
      release = await holdWorker(page);
      await redo.click();
      await page.locator("#btnSaveTop").click();
      await page.locator("#rosoomExportSvg").click();
      assert.deepEqual(files, [], "both wait");
      await release();
      await come(2);
      assert.deepEqual(files, ["drawio", "svg"]);

      // The worker breaks with the question. The picture is still written, and with it the
      // user is told which file is missing.
      files.length = 0;
      await undo.click();
      await redo.waitFor();
      await holdWorker(page);
      await page.locator("#btnSaveTop").click();
      await page.locator("#rosoomExportSvg").click();
      await page.evaluate(() => (window as unknown as { __break: () => number }).__break());
      await come(1);
      assert.deepEqual(files, ["svg"]);
      const parts = s.saveOtherFailed.split("{files}") as string[];
      await page.waitForFunction(([before, after]) => {
        const text = document.querySelector("#toast.show")?.textContent?.trim() ?? "";
        return text.startsWith(before!) && text.endsWith(after!) && text.includes(".drawio");
      }, parts);

      // Closed before the save is written: the user is told that there is no file.
      files.length = 0;
      await page.locator('#enginePanel[data-engine-status="ready"]').waitFor();
      await page.locator('#modeChip.dirty').waitFor({ state: "attached" });
      release = await holdWorker(page);
      await page.locator("#btnSaveTop").click();
      await page.locator("#btnCloseDoc").click();
      await page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"] .btn-primary').click();
      await page.locator("#btnOpenTop:focus").waitFor();
      await page.waitForFunction(why => document.querySelector("#toast.show")?.textContent?.trim() === why,
        s.saveClosed as string);
      await release();
      assert.deepEqual(files, []);
    }
    assert.deepEqual(errors, []);
    await context.close();
  });

  test(name + " letters without a colour are white on a dark page and black on a light one, also while typed", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, context, errors } = await openApp(browser, origin);
    // The page decides, not the look of the app, so each is with the other one here.
    for (const [lang, word, line] of [["en", "Plan", "Revise"], ["ar", "خطة", "إعادة"]] as const) {
      await setLang(page, lang);
      for (const [theme, paper, ink] of [["light", "#1C1F24", 255], ["dark", "#FFFFFF", 0]] as const) {
        if (await page.locator("html").getAttribute("data-theme") !== theme) await page.locator("#themeToggle").click();
        await page.locator(`html[data-theme="${theme}"]`).waitFor();
        const source = `<mxfile><diagram name="Page"><mxGraphModel pageWidth="320" pageHeight="200" background="${paper}">
          <root><mxCell id="0"/><mxCell id="1" parent="0"/>
          <mxCell id="n" value="${word}" vertex="1" parent="1" style="text;html=0;align=center;verticalAlign=middle;fontSize=40;"><mxGeometry x="20" y="20" width="280" height="60" as="geometry"/></mxCell>
          <mxCell id="e" value="${line}" edge="1" parent="1" style="curved=1;html=0;strokeWidth=2.5;strokeColor=#698EFF;fontSize=40;rosoomAutoCurve=1;"><mxGeometry relative="1" as="geometry"><mxPoint x="10" y="150" as="sourcePoint"/><mxPoint x="310" y="150" as="targetPoint"/></mxGeometry></mxCell>
          </root></mxGraphModel></diagram></mxfile>`;
        await page.locator("#fileInput").setInputFiles({
          name: "page.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: Buffer.from(source),
        });
        await page.locator('#rosoomEditor[data-rosoom-nodes="1"][data-rosoom-edges="1"]').waitFor();
        await page.locator("#rosoomFitPage").click();
        /** Wait until the upper and the lower half of the page have letters or none. */
        const letters = (upper: boolean, lower: boolean) => page.waitForFunction(([ink, ...wanted]) => {
          const c = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
          const { data } = c.getContext("2d")!.getImageData(0, 0, c.width, c.height);
          const rows: number[] = [];
          let named = 0;
          for (let y = 0; y < c.height; y++) {
            let own = 0, sheet = 0;
            for (let i = y * c.width * 4; i < (y + 1) * c.width * 4; i += 4) {
              if (data[i + 3] !== 255) continue;
              sheet++;
              if (data[i] === ink && data[i + 1] === ink && data[i + 2] === ink) own++;
              // The dark blue the engine gave such labels before.
              if (data[i] === 35 && data[i + 1] === 57 && data[i + 2] === 82) named++;
            }
            if (sheet) rows.push(own);
          }
          const half = rows.length >> 1;
          const sum = (part: number[]) => part.reduce((a, b) => a + b, 0);
          const found = [sum(rows.slice(0, half)), sum(rows.slice(half))];
          return rows.length > 100 && !named && found.every((n, i) => wanted[i] ? n > 40 : n === 0);
        }, [ink, upper, lower] as const);
        await letters(true, true);
        for (const [kind, text] of [["node", word], ["edge", line]] as const) {
          await page.locator(`#rosoomOutlineList [data-target-kind="${kind}"] button`).first().press("F2");
          const field = page.locator("#sceneText");
          await page.locator("#sceneText:focus").waitFor();
          await page.locator('.scene-text[style*="opacity: 1"]').waitFor();
          const color = () => field.evaluate(el => getComputedStyle(el).color);
          assert.equal(await field.inputValue(), text);
          assert.equal(await color(), `rgb(${ink}, ${ink}, ${ink})`, `${kind} in ${lang} on ${paper}`);
          // The field stands in for the drawn letters.
          await letters(kind !== "node", kind !== "edge");
          await field.fill(text + "2");
          assert.equal(await color(), `rgb(${ink}, ${ink}, ${ink})`);
          await page.keyboard.press("Enter");
          await page.locator("#sceneText").waitFor({ state: "hidden" });
          await letters(true, true);
        }
        // What is only shown is not saved.
        const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
        const saved = (await readDownload(file)).toString("utf8");
        assert.ok(saved.includes(word + "2") && saved.includes(line + "2"), saved);
        assert.doesNotMatch(saved, /fontColor/);
        await page.locator("#modeChip:not(.dirty)").waitFor({ state: "attached" });
        await closeDoc(page);
      }
    }
    assert.deepEqual(errors, []);
    await context.close();
  });

  test(name + " a diagram too large even to read whole opens read-only with what fits", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    await page.locator("#fileInput").setInputFiles({
      name: "huge.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: hugeDrawio(),
    });
    await page.locator("#rosoomViewOnlyBanner").waitFor();
    for (const [lang, words] of [["en", /too large to edit here/], ["ar", /أكبر من أن يُحرَّر/]] as const) {
      await setLang(page, lang);
      assert.match(await page.locator("#rosoomViewOnlyBanner").innerText(), words);
    }
    // What fits is drawn and listed, and the editor says part is left out.
    await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor();
    await page.locator("#rosoomPartialBanner").waitFor();
    // Read-only diagrams list no shapes; what fits is drawn on the canvas.
    const ink = await page.locator("#engineCanvas").evaluate((c: HTMLCanvasElement) => {
      const d = c.getContext("2d")!.getImageData(0, 0, c.width, c.height).data;
      let n = 0;
      for (let i = 0; i < d.length; i += 4) {
        if (d[i + 3] > 0 && (d[i] < 160 || d[i + 1] < 160 || d[i + 2] < 160)) n++;
      }
      return n;
    });
    assert.ok(ink > 200, "the shapes that fit are drawn: " + ink + " dark pixels");
    assert.equal(await page.getByText(/can.t be shown here/i).count(), 0);
    assert.ok(await page.locator("#rosoomAddRect").isDisabled());
    assert.deepEqual(errors, []);
  });

  test(name + " Ctrl+Z and Ctrl+Y undo and redo in a diagram from every place but a field that is typed in, in both languages", async t => {
    const { page, errors } = await openPorts(t);
    await theKeysUndoAndRedo(page, {
      undo: "rosoomUndo", redo: "rosoomRedo", area: "pageAreaDiagram", remove: "#rosoomDelete",
      rev: () => diagramRev(page), isRev: rev => isDiagramRev(page, rev),
      places: [SCENE.list, "#rosoomAddRect", "#shapeFill", "#shapeLineWidth", "#rosoomZoomLevel"],
      size: "#shapeLineWidth", typed: [],
    });
    assert.deepEqual(errors, []);
  });

  test(name + " the look of a shape and a connector: each choice is one undo step and is saved, in both languages", async t => {
    const { page, errors, load } = await openPorts(t);
    // [the control, what is done, before, after]
    type Choice = [string, () => Promise<unknown>, string, string];
    const press = (id: string) => () => page.locator("#" + id).click();
    const width = (text: string) => async () => { await typeWidth(page, text); await page.keyboard.press("Enter"); };
    const all = async (choices: Choice[]) => {
      for (const [id, choose, before, after] of choices) {
        await holds(page, id, before);
        const was = await diagramRev(page);
        await choose();
        await holds(page, id, after);
        await isDiagramRev(page, was + 1);
        await page.locator("#rosoomUndo:enabled").click();
        await holds(page, id, before);
        await isDiagramRev(page, was + 2);
        await page.locator("#rosoomRedo:enabled").click();
        await holds(page, id, after);
        await isDiagramRev(page, was + 3);
      }
    };
    const start = await page.locator("#shapeTextColor").inputValue();
    // The file names no width. draw.io draws such a line 1 wide, and so does the engine.
    await holds(page, "shapeLineWidth", "1");
    await all([
      ["shapeTextColor", () => paint(page, "shapeTextColor", "#a00020"), start, "#a00020"],
      ["shapeFill", () => paint(page, "shapeFill", "#fff0c0"), "#dae8fc", "#fff0c0"],
      ["shapeOutline", () => paint(page, "shapeOutline", "#0050c0"), "#6c8ebf", "#0050c0"],
      ["shapeLineWidth", width("٤٫٢٥"), "1", "4.25"],
    ]);
    // Another colour leaves the width as it is.
    await paint(page, "shapeOutline", "#0050c1");
    await holds(page, "shapeOutline", "#0050c1");
    await holds(page, "shapeLineWidth", "4.25");
    await page.locator("#rosoomUndo:enabled").click();
    await holds(page, "shapeOutline", "#0050c0");
    // None, and a colour again.
    for (const [none, id] of [["shapeNoFill", "shapeFill"], ["shapeNoOutline", "shapeOutline"]] as const) {
      const had = await page.locator("#" + id).inputValue();
      await page.locator("#" + none).click();
      await page.locator(`#${id}State`).getByText(WORDS.en!.shapeNone!, { exact: true }).waitFor();
      assert.ok(await page.locator("#" + none).isDisabled());
      await page.locator("#rosoomUndo:enabled").click();
      await holds(page, id, had);
      await page.locator(`#${none}:enabled`).waitFor();
    }
    // A width that means nothing is refused in words, and changes nothing.
    const was = await diagramRev(page);
    await width("wide")();
    await holds(page, "shapeLineWidth", "4.25");
    await page.getByText("Type a line width from 0.1 to 64.").first().waitFor({ state: "attached" });
    assert.equal(await diagramRev(page), was);

    // A width begun for the shape stays with it when the connector is pressed.
    await typeWidth(page, "2");
    await page.locator(EDGE).first().click();
    await holds(page, "shapeLineWidth", "1");
    await page.locator(SCENE.list).first().click();
    await holds(page, "shapeLineWidth", "2");

    await page.locator(EDGE).first().click();
    const line = await page.locator("#shapeOutline").inputValue();
    await all([
      ["shapeOutline", () => paint(page, "shapeOutline", "#108030"), line, "#108030"],
      ["shapeLineWidth", width("3"), "1", "3"],
      ["shapeDashed", press("shapeDashed"), "false", "true"],
    ]);
    for (const id of ["shapeTextColor", "shapeFill", "shapeNoFill", "shapeNoOutline"]) {
      assert.ok(await page.locator("#" + id).isDisabled(), id);
    }

    // What cannot be changed says why, in both languages. Everything is inside its panel.
    await page.locator("#rosoomAddText").click();
    await page.locator('#rosoomEditor[data-rosoom-nodes="3"]').waitFor();
    const note = page.locator("#shapeLookNote");
    for (const lang of ["ar", "en"] as const) {
      await page.setViewportSize({ width: 1440, height: 1000 });
      if (await page.evaluate(() => document.documentElement.lang) !== lang) {
        await page.locator(`#langToggle[data-lang="${lang}"]`).click();
      }
      await page.locator(`html[lang="${lang}"]`).waitFor();
      const words = WORDS[lang]!;
      for (const [entry, own] of [
        [page.locator(EDGE).first(), "shapeNoteConnector"],
        [page.locator(SCENE.list).nth(2), "shapeNoteTextBox"],
        [page.locator(SCENE.list).first(), "shapeNoteDashes"],
      ] as const) {
        await entry.click();
        await note.getByText(words[own]!).waitFor();
        for (const id of ["shapeFont", "shapeSize", "shapeBold"]) assert.ok(await page.locator("#" + id).isEnabled(), id);
        assert.equal(await page.locator("#shapeFill").isEnabled(), own === "shapeNoteDashes");
      }
      const ids = (await auditIcons(page, lang)).map(icon => icon.id);
      for (const id of ["shapeNoFill", "shapeNoOutline", "shapeDashed"]) assert.ok(ids.includes(id), id);
      for (const size of [{ width: 1440, height: 1000 }, { width: 390, height: 800 }]) {
        await page.setViewportSize(size);
        const outside = await page.locator("#shapeLook").evaluate(form => {
          const box = form.getBoundingClientRect();
          return [...form.querySelectorAll("input, button")].filter(el => {
            const at = el.getBoundingClientRect();
            return at.left < box.left - 1 || at.right > box.right + 1 || at.width < 20;
          }).map(el => el.id);
        });
        assert.deepEqual(outside, [], `${lang} ${size.width}`);
        assert.ok(await page.locator("#engineCanvas").evaluate(el => el.clientHeight) >= 150, "the diagram has room");
      }
      // It works on the narrow screen too.
      await page.locator("#shapeNoFill").click();
      await page.locator("#shapeFillState").getByText(words.shapeNone!, { exact: true }).waitFor();
      await page.locator("#rosoomUndo:enabled").click();
      await holds(page, "shapeFill", "#fff0c0");
    }
    await page.setViewportSize({ width: 1440, height: 1000 });
    // The text box goes again: a saved diagram is opened with the two shapes it had.
    await page.locator(SCENE.list).nth(2).click();
    await page.locator("#rosoomDelete:enabled").click();
    await page.locator('#rosoomEditor[data-rosoom-nodes="2"]').waitFor();

    const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    const saved = await readDownload(file);
    await closeDoc(page);
    await load(saved);
    for (const [id, want] of [["shapeTextColor", "#a00020"], ["shapeFill", "#fff0c0"], ["shapeOutline", "#0050c0"], ["shapeLineWidth", "2"]]) {
      await holds(page, id!, want!);
    }
    await page.locator(SCENE.list).nth(1).click();
    await holds(page, "shapeFill", "#d5e8d4");
    await page.locator(EDGE).first().click();
    for (const [id, want] of [["shapeOutline", "#108030"], ["shapeLineWidth", "3"], ["shapeDashed", "true"]]) {
      await holds(page, id!, want!);
    }
    assert.deepEqual(errors, []);
  });

  test(name + " text without its own color on a dark page is Automatic until a color is chosen, black too", async t => {
    const { page, errors, load } = await openPorts(t);
    await closeDoc(page);
    // The first shape shows the page, the second one is light.
    const dark = portsDrawio.toString("utf8")
      .replace("<mxGraphModel ", '<mxGraphModel background="#1C1F24" ')
      .replace("fillColor=#dae8fc", "fillColor=none");
    assert.ok(dark.includes("#1C1F24") && dark.includes("fillColor=none"));
    await load(Buffer.from(dark));
    const state = page.locator("#shapeTextColorState");
    const says = (words: string) => page.waitForFunction(words =>
      document.getElementById("shapeTextColorState")?.textContent === words, words);
    for (const lang of ["ar", "en"] as const) {
      if (await page.evaluate(() => document.documentElement.lang) !== lang) {
        await page.locator(`#langToggle[data-lang="${lang}"]`).click();
      }
      await page.locator(`html[lang="${lang}"]`).waitFor();
      await says(WORDS[lang]!.shapeColorAuto!);
      assert.ok(await state.isVisible());
    }
    const auto = WORDS.en!.shapeColorAuto!;
    // White, as the text is. A list of colors says nothing when the color it had is chosen,
    // so this is a shade next to it.
    await holds(page, "shapeTextColor", "#fefefe");
    const back = page.locator("#shapeAutoColor");
    assert.ok(await back.isDisabled());
    assert.ok((await auditIcons(page, "en")).some(icon => icon.id === "shapeAutoColor"));
    const was = await diagramRev(page);
    await paint(page, "shapeTextColor", "#000000");
    await says("");
    await holds(page, "shapeTextColor", "#000000");
    await isDiagramRev(page, was + 1);
    await page.locator("#rosoomUndo:enabled").click();
    await says(auto);
    await isDiagramRev(page, was + 2);
    await page.locator("#rosoomRedo:enabled").click();
    await says("");
    // The way back is one step too.
    await back.click();
    await says(auto);
    await holds(page, "shapeTextColor", "#fefefe");
    await isDiagramRev(page, was + 4);
    assert.ok(await back.isDisabled());
    await page.locator("#rosoomUndo:enabled").click();
    await says("");
    await isDiagramRev(page, was + 5);
    const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    const saved = await readDownload(file);
    assert.equal(saved.toString("utf8").split("fontColor=#000000").length, 2);
    await closeDoc(page);
    await load(saved);
    await holds(page, "shapeTextColor", "#000000");
    await says("");
    await page.locator(SCENE.list).nth(1).click();
    await says(auto);
    await holds(page, "shapeTextColor", "#010101");
    assert.deepEqual(errors, []);
  });

  test(name + " several shapes on a dark page get one text color, or Automatic, in one step each, and are saved", async t => {
    const { page, errors, load } = await openPorts(t);
    await closeDoc(page);
    // Both of the first are black on a light shape, but only the second says so. The third has
    // a red word.
    const words = "plain &lt;font color=&quot;#ff0000&quot;&gt;red&lt;/font&gt;";
    const xml = portsDrawio.toString("utf8")
      .replace("<mxGraphModel ", '<mxGraphModel background="#1C1F24" ')
      .replace("fillColor=#d5e8d4", "fontColor=#000000;fillColor=#d5e8d4")
      .replace("</root>", `<mxCell id="n3" value="${words}" style="text;html=1;" vertex="1" parent="1">` +
        '<mxGeometry x="80" y="320" width="160" height="60" as="geometry"/></mxCell></root>');
    assert.ok(xml.includes("#1C1F24") && xml.includes("fontColor=#000000") && xml.includes("n3"));
    await load(Buffer.from(xml), 3);
    const says = (words: string) => page.waitForFunction(words =>
      document.getElementById("shapeTextColorState")?.textContent === words, words);
    const { shapeColorAuto: auto, shapeMixed: mixed } = WORDS.en!;
    const shape = (at: number) => page.locator(SCENE.list).nth(at);
    const each = async (want: string[]) => {
      for (const [at, words] of want.entries()) {
        await shape(at).click();
        await says(words);
      }
    };
    const chosen = (count: number) => page.waitForFunction(
      count => document.querySelectorAll('#rosoomOutlineList button[aria-pressed="true"]').length === count, count);
    const all = async () => {
      await shape(0).click();
      for (const at of [1, 2]) await shape(at).click({ modifiers: ["ControlOrMeta"] });
      await chosen(3);
    };
    const start = [auto!, "", mixed!];
    await each(start);
    const back = page.locator("#shapeAutoColor");
    // Automatic black and chosen black are not the same.
    await shape(0).click();
    await shape(1).click({ modifiers: ["ControlOrMeta"] });
    await chosen(2);
    await says(mixed!);
    assert.ok(await back.isEnabled());
    await all();
    await says(mixed!);
    await holds(page, "shapeTextColor", "#010101");
    const was = await diagramRev(page);
    await paint(page, "shapeTextColor", "#00aa00");
    await says("");
    await holds(page, "shapeTextColor", "#00aa00");
    await isDiagramRev(page, was + 1);
    await page.locator("#rosoomUndo:enabled").click();
    await says(mixed!);
    await isDiagramRev(page, was + 2);
    await back.click();
    await says(auto!);
    await isDiagramRev(page, was + 3);
    assert.ok(await back.isDisabled());
    await page.locator("#rosoomUndo:enabled").click();
    await says(mixed!);
    await isDiagramRev(page, was + 4);
    await each(start);
    // The keys take back a change to all of them too, and a click on the button that turns
    // itself off.
    await watchStepKeys(page);
    await all();
    await paint(page, "shapeTextColor", "#00aa00");
    await says("");
    await isDiagramRev(page, was + 5);
    await pressStep(page, "Control+z");
    await says(mixed!);
    await isDiagramRev(page, was + 6);
    await back.click();
    await says(auto!);
    await isDiagramRev(page, was + 7);
    assert.ok(await back.isDisabled());
    await pressStep(page, "Control+z");
    await says(mixed!);
    await isDiagramRev(page, was + 8);
    await each(start);
    // A connector among them stays as it is.
    await all();
    await page.locator(EDGE).first().click({ modifiers: ["ControlOrMeta"] });
    await chosen(4);
    await back.click();
    await says(auto!);
    await isDiagramRev(page, was + 9);
    const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    const saved = await readDownload(file);
    assert.doesNotMatch(saved.toString("utf8"), /fontColor=#000000|#ff0000/i);
    await closeDoc(page);
    await load(saved, 3);
    await each([auto!, auto!, auto!]);
    assert.deepEqual(errors, []);
  });

  test(name + " the letters of a label: font, size, styles and side are one undo step each and are saved, in both languages", async t => {
    const { page, errors, load } = await openPorts(t);
    const press = (id: string) => () => page.locator("#" + id).click();
    const size = (text: string) => async () => {
      await page.locator("#shapeSize").click();
      await page.keyboard.press("ControlOrMeta+a");
      await page.keyboard.type(text);
      await page.keyboard.press("Enter");
    };
    const all = async (choices: [string, () => Promise<unknown>, string, string][]) => {
      for (const [id, choose, before, after] of choices) {
        await holds(page, id, before);
        const was = await diagramRev(page);
        await choose();
        await holds(page, id, after);
        await isDiagramRev(page, was + 1);
        await page.locator("#rosoomUndo:enabled").click();
        await holds(page, id, before);
        await page.locator("#rosoomRedo:enabled").click();
        await holds(page, id, after);
        await isDiagramRev(page, was + 3);
      }
    };
    const font = page.locator("#shapeFont");
    // The file names no font. This page has these two, and offers no other.
    await holds(page, "shapeFont", "");
    assert.deepEqual(await font.locator("option:enabled").evaluateAll(els => els.map(el => el.textContent)),
      ["Carlito", "Noto Naskh Arabic"]);
    await all([
      ["shapeFont", () => font.selectOption("Carlito"), "", "Carlito"],
      ["shapeFont", () => font.selectOption("Noto Naskh Arabic"), "Carlito", "Noto Naskh Arabic"],
      ["shapeSize", size("١٨"), "12", "18"],
      ["shapeSize", press("shapeSizeLarger"), "18", "20"],
      ["shapeSize", press("shapeSizeSmaller"), "20", "18"],
      ["shapeBold", press("shapeBold"), "false", "true"],
      ["shapeItalic", press("shapeItalic"), "false", "true"],
      ["shapeUnderline", press("shapeUnderline"), "false", "true"],
      ["shapeAlignLeft", press("shapeAlignLeft"), "false", "true"],
      ["shapeAlignRight", press("shapeAlignRight"), "false", "true"],
    ]);
    await holds(page, "shapeAlignLeft", "false");
    // A size a diagram cannot have is refused in words, and changes nothing.
    const was = await diagramRev(page);
    await size("300")();
    await holds(page, "shapeSize", "18");
    await page.getByText("Type a text size from 4 to 256.").first().waitFor({ state: "attached" });
    assert.equal(await diagramRev(page), was);

    await page.locator(EDGE).first().click();
    await all([
      ["shapeFont", () => font.selectOption("Carlito"), "", "Carlito"],
      ["shapeSize", size("16"), await page.locator("#shapeSize").inputValue(), "16"],
      ["shapeBold", press("shapeBold"), "false", "true"],
    ]);

    // What a label cannot have says why in its tooltip, in both languages.
    for (const lang of ["ar", "en"] as const) {
      if (await page.evaluate(() => document.documentElement.lang) !== lang) {
        await page.locator(`#langToggle[data-lang="${lang}"]`).click();
      }
      await page.locator(`html[lang="${lang}"]`).waitFor();
      const words = WORDS[lang]!;
      const why = async (id: string, reason: string) => {
        await page.locator(`#tip-${id} .tip-text`).getByText(words[reason]!).waitFor({ state: "attached" });
        assert.ok(await page.locator("#" + id).isDisabled(), id);
      };
      await page.locator(EDGE).first().click();
      for (const id of ["shapeAlignLeft", "shapeAlignCenter", "shapeAlignRight"]) await why(id, "shapeSideOff");
      await why("shapeJustify", "shapeJustifyOff");
      for (const id of ["shapeSizeSmaller", "shapeSizeLarger"]) await why(id, "shapeSizeStepLine");
      await page.locator("#shapeLookNote").getByText(words.shapeNoteAllWords!).waitFor();
      await page.locator(SCENE.list).first().click();
      await page.locator("#shapeAlignLeft:enabled").waitFor();
      assert.equal(await page.locator("#shapeAlignLeft").getAttribute("aria-label"), words.shapeAlignLeft);
      await why("shapeJustify", "shapeJustifyOff");
      const ids = (await auditIcons(page, lang)).map(icon => icon.id);
      for (const id of ["shapeBold", "shapeSizeLarger", "shapeAlignLeft", "rosoomSelectSeveral"]) assert.ok(ids.includes(id), id);
    }
    // They work on a narrow screen too.
    await page.setViewportSize({ width: 390, height: 800 });
    await press("shapeAlignCenter")();
    await holds(page, "shapeAlignCenter", "true");
    await press("shapeUnderline")();
    await holds(page, "shapeUnderline", "false");
    await font.selectOption("Carlito");
    await holds(page, "shapeFont", "Carlito");
    await page.setViewportSize({ width: 1440, height: 1000 });

    const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    const saved = await readDownload(file);
    await closeDoc(page);
    await load(saved);
    for (const [id, want] of [["shapeFont", "Carlito"], ["shapeSize", "18"], ["shapeBold", "true"], ["shapeItalic", "true"], ["shapeUnderline", "false"], ["shapeAlignCenter", "true"]]) {
      await holds(page, id!, want!);
    }
    await page.locator(EDGE).first().click();
    for (const [id, want] of [["shapeFont", "Carlito"], ["shapeSize", "16"], ["shapeBold", "true"], ["shapeItalic", "false"]]) {
      await holds(page, id!, want!);
    }
    assert.deepEqual(errors, []);
  });

  test(name + " several objects of a diagram get their letters together: mouse, list, narrow screen, one undo, saved", async t => {
    const { page, errors, load } = await openPorts(t);
    // One font this page does not have, and another size.
    const xml = portsDrawio.toString().replace('fillColor=#dae8fc;', 'fontFamily=Georgia;fontSize=20;fillColor=#dae8fc;');
    assert.notEqual(xml, portsDrawio.toString());
    await closeDoc(page);
    await load(Buffer.from(xml));
    await holds(page, "shapeFont", "Georgia");
    await page.locator("#shapeFont option:checked").getByText("Georgia (saved, not shown)").waitFor({ state: "attached" });
    await page.locator("#shapeFontNote").getByText("Georgia is saved in the file").waitFor();

    // Shift and a press on the page take the other shape too.
    await page.locator(SCENE.list).nth(1).click();
    await waitNum(page, SCENE.box, SCENE.at + "x", 380);
    const box = (await page.locator(SCENE.box).boundingBox())!;
    const middle = [box.x + box.width / 2, box.y + box.height / 2] as const;
    await page.locator(SCENE.list).first().click();
    await waitNum(page, SCENE.box, SCENE.at + "x", 80);
    const chosen = (count: number) => page.waitForFunction(
      count => document.querySelectorAll('#rosoomOutlineList button[aria-pressed="true"]').length === count, count);
    await page.keyboard.down("Shift");
    await page.mouse.click(...middle);
    await page.keyboard.up("Shift");
    await chosen(2);
    await page.locator("#diagramBounds").getByText("Selected objects: 2").waitFor();
    assert.equal(await page.locator(".scene-also-frame").count(), 1);
    assert.ok(await page.locator("#rosoomDelete").isDisabled() && await page.locator("#rosoomEditText").isDisabled());
    // What they do not share is shown as different.
    await holds(page, "shapeFont", "-");
    await holds(page, "shapeSize", "12+");
    await page.locator("#shapeFillState").getByText(WORDS.en!.shapeMixed!).waitFor();
    // Each gets the next size of its own, in one step.
    const was = await diagramRev(page);
    await page.locator("#shapeSizeLarger").click();
    await holds(page, "shapeSize", "14+");
    await isDiagramRev(page, was + 1);
    await page.locator("#rosoomUndo:enabled").click();
    await holds(page, "shapeSize", "12+");
    await chosen(2);

    // The connector too, from the list. The side is only for the two shapes.
    await page.locator(EDGE).first().click({ modifiers: ["ControlOrMeta"] });
    await chosen(3);
    await page.locator('#rosoomSelectedCount[role="status"]').getByText("Selected objects: 3").waitFor({ state: "attached" });
    await page.locator("#shapeLookNote").getByText(WORDS.en!.shapeNoteAllWords!).waitFor();
    await page.locator("#shapeLookNote").getByText(WORDS.en!.shapeNoteSizeStep!).waitFor();
    // The connector has a frame on the page as well.
    const line = (await page.locator(".scene-also-frame[data-edge-id]").boundingBox())!;
    assert.ok(line.width > 100 && line.height >= 10, JSON.stringify(line));
    await page.locator("#shapeAlignRight").click();
    await holds(page, "shapeAlignRight", "true");
    await page.locator("#pdfViewport").focus();
    await page.keyboard.press("Control+b");
    await holds(page, "shapeBold", "true");
    await isDiagramRev(page, was + 4);
    await page.locator("#rosoomUndo:enabled").click();
    await holds(page, "shapeBold", "false");
    await page.locator("#rosoomRedo:enabled").click();
    await holds(page, "shapeBold", "true");
    // Of the three, one is changed alone: then it is mixed.
    await page.locator(SCENE.list).nth(1).click();
    await chosen(1);
    await page.locator("#shapeBold").click();
    await holds(page, "shapeBold", "false");

    // A finger has no Shift key: a button says that each press adds.
    await page.setViewportSize({ width: 390, height: 800 });
    await page.locator("#rosoomSelectSeveral").click();
    await holds(page, "rosoomSelectSeveral", "true");
    await page.locator(SCENE.list).first().click();
    await chosen(2);
    await holds(page, "shapeBold", "mixed");
    await page.locator("#shapeItalic").click();
    await holds(page, "shapeItalic", "true");
    await page.locator("#rosoomSelectSeveral").click();
    await page.locator(SCENE.list).first().click();
    await chosen(1);
    await page.setViewportSize({ width: 1440, height: 1000 });

    // The font of the file is still named there.
    const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    const saved = await readDownload(file);
    assert.match(saved.toString(), /fontFamily=Georgia;/);
    await closeDoc(page);
    await load(saved);
    for (const [id, want] of [["shapeFont", "Georgia"], ["shapeSize", "20"], ["shapeBold", "true"], ["shapeItalic", "true"], ["shapeAlignRight", "true"]]) {
      await holds(page, id!, want!);
    }
    await page.locator(SCENE.list).nth(1).click();
    for (const [id, want] of [["shapeBold", "false"], ["shapeItalic", "true"], ["shapeAlignRight", "true"]]) await holds(page, id!, want!);
    await page.locator(EDGE).first().click();
    for (const [id, want] of [["shapeBold", "true"], ["shapeItalic", "false"]]) await holds(page, id!, want!);
    assert.deepEqual(errors, []);
  });

  test(name + " a shape of a diagram gets its look while its text is typed or composed, and is moved right after", async t => {
    const { page, errors } = await openPorts(t);
    await page.evaluate(() => {
      const seen = Object.assign(window as unknown as { __left: string[] }, { __left: [] }).__left;
      window.addEventListener("keydown", ev => {
        if (ev.ctrlKey && /^Key[BIU]$/.test(ev.code) && !ev.defaultPrevented) seen.push(ev.code);
      });
    });
    const text = await openText(page);
    const old = await text.inputValue();
    await page.keyboard.press("ControlOrMeta+End");
    await page.keyboard.type(" one");
    for (const [key, id] of [["b", "shapeBold"], ["i", "shapeItalic"], ["u", "shapeUnderline"]] as const) {
      await page.keyboard.press("Control+" + key);
      await holds(page, id, "true");
      assert.ok(await text.evaluate(el => el === document.activeElement), "the caret stays in the text");
    }
    // The field shows the letters as they are drawn.
    await page.waitForFunction(() => {
      const style = getComputedStyle(document.querySelector("#sceneText")!);
      return Number(style.fontWeight) >= 600 && style.fontStyle === "italic";
    });
    await page.keyboard.type(" two");
    const compose = (kind: string, data: string) => text.evaluate((el, [kind, data]) => {
      const area = el as HTMLTextAreaElement;
      if (kind === "input") area.setRangeText(data!, area.selectionStart, area.selectionEnd, "end");
      el.dispatchEvent(kind === "input"
        ? new InputEvent("input", { data, isComposing: true, bubbles: true, inputType: "insertCompositionText" })
        : new CompositionEvent(kind!, { data, bubbles: true }));
    }, [kind, data] as const);
    await compose("compositionstart", "");
    await compose("input", " كلمة");
    assert.ok(await text.evaluate(el => !el.dispatchEvent(new KeyboardEvent("keydown", {
      key: "b", code: "KeyB", ctrlKey: true, isComposing: true, bubbles: true, cancelable: true,
    }))), "the browser does not get the key");
    await holds(page, "shapeBold", "false");
    assert.equal(await text.inputValue(), old + " one two كلمة", "the word is still there");
    await compose("compositionend", " كلمة");
    assert.deepEqual(await page.evaluate(() => (window as unknown as { __left: string[] }).__left), []);

    // A look is chosen with the text still open. All of the text is kept.
    await paint(page, "shapeFill", "#fff0c0");
    await holds(page, "shapeFill", "#fff0c0");
    await page.locator(SCENE.list).first().getByText(old + " one two كلمة").waitFor();
    // The object can be moved right after, and each of the three is an undo step of its own.
    const x = await num(page, SCENE.box, SCENE.at + "x");
    await dragBy(page, SCENE.box, 60, 20);
    await page.waitForFunction(([box, at, x]) =>
      Number(document.querySelector(box as string)?.getAttribute(at as string)) > (x as number) + 10, [SCENE.box, SCENE.at + "x", x] as const);
    await page.locator("#rosoomUndo:enabled").click();
    await waitNum(page, SCENE.box, SCENE.at + "x", x);
    await holds(page, "shapeFill", "#fff0c0");
    await page.locator("#rosoomUndo:enabled").click();
    await holds(page, "shapeFill", "#dae8fc");
    await page.locator(SCENE.list).first().getByText(old + " one two كلمة").waitFor();
    // With the text open again and a new size, it can still be sized and turned.
    await openText(page);
    await page.keyboard.press("Control+b");
    await holds(page, "shapeBold", "true");
    await page.locator("#sceneText:focus").waitFor();
    const [w, angle] = [await num(page, SCENE.box, SCENE.at + "w"), await num(page, SCENE.box, SCENE.at + "angle")];
    await dragBy(page, "#rosoomResizeHandle", 50, 20);
    await page.waitForFunction(([box, at, w]) =>
      Number(document.querySelector(box as string)?.getAttribute(at as string)) > (w as number) + 10, [SCENE.box, SCENE.at + "w", w] as const);
    await openText(page);
    await page.keyboard.press("Control+u");
    await holds(page, "shapeUnderline", "false");
    await dragBy(page, "#rosoomRotateHandle", 60, 30);
    await page.waitForFunction(([box, at, angle]) =>
      Number(document.querySelector(box as string)?.getAttribute(at as string)) !== angle, [SCENE.box, SCENE.at + "angle", angle] as const);
    await page.locator(SCENE.list).first().getByText(old + " one two كلمة").waitFor();
    assert.deepEqual(errors, []);
  });

  test(name + " Ctrl+S saves a line width that is still typed, and Recover edits brings a lost look back", async t => {
    const { page, errors } = await openPorts(t);
    await typeWidth(page, "7");
    const [file] = await Promise.all([page.waitForEvent("download"), page.keyboard.press("ControlOrMeta+s")]);
    assert.match((await readDownload(file)).toString(), /strokeWidth=7;/);
    const start = await diagramRev(page);
    await holdWorker(page);
    await paint(page, "shapeFill", "#fff0c0");
    const lost = await page.evaluate(() => (window as unknown as { __break: () => number }).__break());
    assert.ok(lost > 0, "an edit was on its way");
    // Only typed text goes on by itself. The document does not have the colour yet.
    await page.locator("#engineRecover").waitFor();
    await holds(page, "shapeFill", "#dae8fc");
    await page.locator("#engineRecover").click();
    await holds(page, "shapeFill", "#fff0c0");
    await isDiagramRev(page, start + 1);
    await holds(page, "shapeLineWidth", "7");
    await page.locator("#shapeNoFill:enabled").click();
    await isDiagramRev(page, start + 2);
    assert.deepEqual(errors, []);
  });

  test(name + " the look of a locked shape and of a picture says in both languages why it stays", async t => {
    const { page, errors } = await openPorts(t);
    await closeDoc(page);
    const note = page.locator("#shapeLookNote");
    const says = async (key: string) => {
      for (const lang of ["ar", "en"] as const) {
        if (await page.evaluate(() => document.documentElement.lang) !== lang) {
          await page.locator(`#langToggle[data-lang="${lang}"]`).click();
        }
        await note.getByText(WORDS[lang]![key]!, { exact: true }).waitFor();
      }
      for (const id of [
        "shapeTextColor", "shapeFill", "shapeNoFill", "shapeOutline", "shapeNoOutline", "shapeLineWidth", "shapeDashed", "shapeAutoColor",
        "shapeFont", "shapeSize", "shapeSizeLarger", "shapeBold", "shapeItalic", "shapeUnderline", "shapeAlignLeft", "shapeJustify",
      ]) {
        assert.ok(await page.locator("#" + id).isDisabled(), id);
      }
    };
    const layer = '<mxCell id="1" parent="0"/>';
    const xml = portsDrawio.toString();
    assert.ok(xml.includes(layer));
    await page.locator("#fileInput").setInputFiles({
      name: "locked.drawio", mimeType: "application/vnd.jgraph.mxfile",
      buffer: Buffer.from(xml.replace(layer, '<mxCell id="1" parent="0" style="locked=1;"/>')),
    });
    await page.locator('#rosoomEditor[data-rosoom-nodes="2"]').waitFor();
    for (const list of [SCENE.list, EDGE]) {
      await page.locator(list).first().click();
      await says("shapeNoteLocked");
    }
    await closeDoc(page);
    await page.locator("#fileInput").setInputFiles({ name: "remote.svg", mimeType: "image/svg+xml", buffer: INERT_REMOTE_SVG });
    await page.locator("#rosoomReadOnlySvgBanner").waitFor();
    await says("shapeNoteViewOnly");
    assert.deepEqual(errors, []);
  });
}
