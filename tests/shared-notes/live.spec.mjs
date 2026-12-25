import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { chromium, firefox, webkit } from "playwright";
import { PNG } from "pngjs";
import { host } from "./host.mjs";

async function pictures(pages, name) {
  for (const page of pages) {
    await page.mouse.move(520, 520);
    await page.evaluate(() => document.fonts.ready);
  }
  const images = await Promise.all(
    pages.map(async (page) =>
      PNG.sync.read(
        await page.screenshot({
          animations: "disabled",
          caret: "hide",
          scale: "device",
        }),
      ),
    ),
  );
  const { width, height } = images[0];
  assert.equal(width, 2240);
  const gap = 48;
  const both = new PNG({ width: width * 2 + gap, height });
  images.forEach((image, i) =>
    PNG.bitblt(image, both, 0, 0, width, height, i * (width + gap), 0),
  );
  writeFileSync("target/shared-notes/" + name + ".png", PNG.sync.write(both));
}

for (const engine of [chromium, firefox, webkit]) {
  test(
    engine.name() + " shares English and Arabic through an offline reload",
    { timeout: 120000 },
    async (t) => {
      const server = await host();
      t.after(() => server.close());
      const browser = await engine.launch();
      t.after(() => browser.close());
      const pages = await Promise.all(
        ["en-US", "ar-SA"].map((locale) =>
          browser.newPage({
            locale,
            viewport: { width: 1120, height: 790 },
            deviceScaleFactor: 2,
            colorScheme: "dark",
          }),
        ),
      );
      const [a, b] = pages;
      const area = (page) => page.locator("#editorSurface");
      const status = (page, state) =>
        page
          .locator('#sharedStatus[data-state="' + state + '"]')
          .waitFor({ timeout: 17000 });
      const value = (page) => area(page).inputValue();
      const append = async (page, text) => {
        await area(page).focus();
        await area(page).evaluate((el) =>
          el.setSelectionRange(el.value.length, el.value.length),
        );
        await page.keyboard.insertText(text);
      };
      // Both say "synced" with the words also while an edit of one of them, such as an undo,
      // is still on its way to the other: the same text belongs to it.
      const matching = async (words) => {
        for (const end = Date.now() + 18000; ; ) {
          const seen = await Promise.all(
            pages.map((page) =>
              page.evaluate(() => [
                document.querySelector("#sharedStatus")?.dataset.state,
                document.querySelector("#editorSurface")?.value ?? "",
              ]),
            ),
          );
          const [[, text], [, other]] = seen;
          const there = seen.every(
            ([state, value]) =>
              state === "synced" && words.every((word) => value.includes(word)),
          );
          if ((there && text === other) || Date.now() > end) {
            assert.equal(other, text);
            assert(there, "not synced with every word: " + JSON.stringify(seen));
            for (const word of words)
              assert.equal(text.split(word).length, 2, word);
            return text;
          }
          await a.waitForTimeout(50);
        }
      };
      for (const page of pages) {
        page.setDefaultTimeout(12000);
        page.on("pageerror", (error) =>
          console.error(
            engine.name(),
            error.message.replace(/[a-f0-9]{48}/g, "[ticket]"),
          ),
        );

        page.on("dialog", (dialog) => dialog.accept());
      }
      try {
        const resources = [];
        a.on("request", (request) =>
          resources.push(new URL(request.url()).pathname),
        );
        await a.goto(server.origin);
        await a.locator("#btnKeepTop").waitFor({ state: "attached" });
        assert(!resources.some((path) => /worker|replica|journal/.test(path)));
        await a.goto("about:blank");
        await a.goto(server.links[0]);
        await status(a, "synced");
        await b.goto(server.links[1]);
        await status(b, "synced");
        assert(resources.includes("/worker.mjs"));
        for (const [idx, page] of pages.entries()) {
          const lang = idx ? "ar" : "en";
          if ((await page.locator("html").getAttribute("lang")) !== lang)
            await page.locator("#langToggle").click();
          await page.locator('html[lang="' + lang + '"]').waitFor();
        }
        const title = "Notes from the coast\n\n";
        await append(a, title);
        await matching([title]);
        const english = "The tide reached the stone steps before dawn.\n\n";
        const arabic = "عند الفجر، وصل المدّ إلى الدرج الحجري.\n\n";
        await Promise.all([append(a, english), append(b, arabic)]);
        const concurrent = await matching([title, english, arabic]);
        assert(
          [title + english + arabic, title + arabic + english].includes(
            concurrent,
          ),
        );
        // The other writer's later edit must survive a local undo.
        await append(a, "temporary");
        await matching(["temporary"]);
        const kept = "بقي ضوء المنارة فوق الماء.\n\n";
        await append(b, kept);
        await matching(["temporary", kept]);
        await area(a).focus();
        await a.keyboard.press("Control+z");
        await a.waitForFunction(
          () =>
            !document
              .querySelector("#editorSurface")
              .value.includes("temporary"),
        );
        assert.equal(
          await matching([title, english, arabic, kept]),
          concurrent + kept,
        );
        const offline = "كتبنا هذه الفقرة دون اتصال عند Cape Point.\n\n";
        const online = "We followed the path to البحر.\n\n";
        await b.context().setOffline(true);
        server.partition(3);
        await status(b, "offline");
        await append(b, offline);
        await b
          .locator('#sharedStatus[data-state="offline"][data-pending="1"]')
          .waitFor();
        assert.match(await b.locator("#sharedStatus").innerText(), /دون اتصال/);
        await b.locator("#langToggle").click();
        await b.locator('html[lang="en"]').waitFor();
        assert.match(await b.locator("#sharedStatus").innerText(), /Offline/);
        await b.locator("#langToggle").click();
        await b.locator('html[lang="ar"]').waitFor();
        await append(a, online);
        await status(a, "synced");
        assert(!(await value(a)).includes(offline));
        // Playwright WebKit blocks navigation itself in offline mode. Cut
        // the network at the host instead, including all static resources.
        if (engine === webkit) {
          server.blockAssets();
          await b.context().setOffline(false);
        }
        // Firefox can miss the network transition after a cached reload.
        // Force a stale hint and suppress the event for the new document.
        await b.addInitScript(() => {
          Object.defineProperty(navigator, "onLine", { get: () => false });
          addEventListener(
            "online",
            (event) => event.stopImmediatePropagation(),
            true,
          );
        });
        await b.reload({ waitUntil: "domcontentloaded" });
        await b
          .locator('#sharedStatus[data-state="offline"][data-pending="1"]')
          .waitFor();
        assert.equal(await value(b), concurrent + kept + offline);
        if (engine === chromium) await pictures(pages, "offline");
        server.reconnect(3);
        await b.context().setOffline(false);
        const result = await matching([
          title,
          english,
          arabic,
          kept,
          online,
          offline,
        ]);
        assert(
          [
            concurrent + kept + offline + online,
            concurrent + kept + online + offline,
          ].includes(result),
        );
        async function verifyCursors() {
          const positions = [
            result.indexOf(online) + online.length - 2,
            result.indexOf(offline) + offline.length - 2,
          ];
          for (const [i, page] of pages.entries()) {
            await area(page).focus();
            await area(page).evaluate(
              (el, offset) => el.setSelectionRange(offset, offset),
              positions[i],
            );
            await area(page).dispatchEvent("select");
          }
          for (const [i, page] of pages.entries()) {
            await page
              .locator('#remoteCursor[data-offset="' + positions[1 - i] + '"]')
              .waitFor();
            const line = (i === 0 ? offline : online).trimEnd();
            const delta = await area(page).evaluate(
              (el, { line, rtl }) => {
                const style = getComputedStyle(el);
                const box = el.getBoundingClientRect();
                const cursor = document
                  .querySelector("#remoteCursor")
                  .getBoundingClientRect();
                const canvas = document
                  .createElement("canvas")
                  .getContext("2d");
                canvas.font = [
                  style.fontWeight,
                  style.fontSize,
                  style.fontFamily,
                ].join(" ");
                canvas.direction = rtl ? "rtl" : "ltr";
                const width = canvas.measureText(line).width;
                const edge = rtl
                  ? box.right -
                    el.clientLeft -
                    parseFloat(style.paddingRight) -
                    width
                  : box.left +
                    el.clientLeft +
                    parseFloat(style.paddingLeft) +
                    width;
                return {
                  distance: Math.abs(cursor.left - edge),
                  edge,
                  left: cursor.left,
                  width,
                  rtl,
                };
              },
              { line, rtl: i === 0 },
            );
            assert(
              delta.distance < 5,
              "Mixed paragraph cursor missed its final punctuation by " +
                JSON.stringify(delta) +
                "px",
            );
          }
        }
        await verifyCursors();
        if (engine === chromium) {
          await pictures(pages, "dark");
          for (const page of pages) await page.locator("#themeToggle").click();
          await verifyCursors();
          await pictures(pages, "light");
        }
        // Use the existing save_plan and verify the exported document.
        const [file] = await Promise.all([
          a.waitForEvent("download"),
          a.locator("#btnSaveTop").click(),
        ]);
        assert.equal(file.suggestedFilename(), "Notes from the coast.txt");
        assert.equal(readFileSync(await file.path(), "utf8"), result);
      } catch (error) {
        for (const page of pages) {
          console.error(
            await page
              .evaluate(() => [
                document.documentElement.lang,
                document.querySelector("#sharedStatus")?.outerHTML,
                document.querySelector("#editorSurface")?.value,
                document.querySelector("#docFilename")?.textContent,
              ])
              .catch(() => []),
          );
        }
        throw error;
      }
    },
  );
}

for (const engine of [chromium, firefox, webkit]) {
  test(
    engine.name() + " anchors selections and queued input to live characters",
    { timeout: 120000 },
    async (t) => {
      const server = await host();
      t.after(() => server.close());
      const browser = await engine.launch();
      t.after(() => browser.close());
      const a = await browser.newPage(),
        b = await browser.newPage();
      const pages = [a, b];
      const area = (p) => p.locator("#editorSurface");
      // Delay delivery to the editor only. The real replica continues accepting
      // the other writer's frames, reproducing input queued on an older view.
      await a.addInitScript(() => {
        const Native = window.Worker;
        window.Worker = class extends Native {
          constructor(...args) {
            super(...args);
            const queue = [];
            this.addEventListener("message", (event) => {
              if (!("text" in event.data)) return;
              window.heldText = event.data.text;
              if (!window.holdViews) return;
              event.stopImmediatePropagation();
              queue.push(event.data);
            });
            window.releaseViews = () => {
              window.holdViews = false;
              for (const data of queue.splice(0))
                this.dispatchEvent(new MessageEvent("message", { data }));
            };
          }
        };
      });
      for (const [i, p] of pages.entries()) {
        p.setDefaultTimeout(12000);
        await p.goto(server.links[i]);
        await p.locator('#sharedStatus[data-state="synced"]').waitFor();
        await area(p).focus();
      }
      const select = (p, start, end = start, direction = "forward") =>
        area(p).evaluate(
          (el, args) => el.setSelectionRange(...args),
          [start, end, direction],
        );
      const selection = (p) =>
        area(p).evaluate((el) => [
          el.selectionStart,
          el.selectionEnd,
          el.selectionDirection,
        ]);
      const check = async (text) => {
        for (const p of pages)
          await p.waitForFunction(
            (expected) =>
              document.querySelector("#editorSurface").value === expected &&
              document.querySelector("#sharedStatus").dataset.state ===
                "synced",
            text,
          );
      };
      const replace = async (p, start, end, text) => {
        await select(p, start, end);
        if (text) await p.keyboard.insertText(text);
        else await p.keyboard.press("Backspace");
      };
      const reset = async (text) => {
        await replace(b, 0, (await area(b).inputValue()).length, text);
        await check(text);
      };
      await reset("abcd");
      await select(a, 2);
      await replace(b, 0, 0, "X");
      await check("Xabcd");
      assert.deepEqual((await selection(a)).slice(0, 2), [3, 3]);
      await a.keyboard.insertText("!");
      await check("Xab!cd");
      await reset("abمرحباcd");
      await select(a, 2, 7, "backward");
      await replace(b, 0, 0, "🌊");
      await check("🌊abمرحباcd");
      assert.deepEqual(await selection(a), [4, 9, "backward"]);
      await a.keyboard.insertText("أهلا");
      await check("🌊abأهلاcd");
      await reset("aaa");
      await select(a, 0, 1);
      await a.evaluate(() => {
        window.holdViews = true;
      });
      await replace(b, 1, 1, "X");
      await a.waitForFunction(() => window.heldText === "aXaa");
      await a.keyboard.press("Backspace");
      await a.evaluate(() => window.releaseViews());
      await check("Xaa");
      await reset("aaa");
      await select(a, 0, 2);
      await a.evaluate(() => {
        window.holdViews = true;
      });
      await replace(b, 1, 1, "X");
      await a.waitForFunction(() => window.heldText === "aXaa");
      await a.keyboard.press("Backspace");
      await a.evaluate(() => window.releaseViews());
      await check("Xa");

      await reset("abcd");
      await select(a, 2);
      await area(a).evaluate((el) => {
        el.dispatchEvent(
          new CompositionEvent("compositionstart", { bubbles: true }),
        );
        el.setRangeText("ن", 2, 2, "end");
        el.dispatchEvent(
          new InputEvent("input", {
            bubbles: true,
            isComposing: true,
            inputType: "insertCompositionText",
            data: "ن",
          }),
        );
      });
      await replace(b, 0, 0, "🌊");
      await b.locator('#sharedStatus[data-state="synced"]').waitFor();
      await a.waitForFunction(() => window.heldText === "🌊abcd");
      assert.equal(await area(a).inputValue(), "abنcd");
      await area(a).evaluate((el) => {
        el.setRangeText("نص", 2, 3, "end");
        el.dispatchEvent(
          new CompositionEvent("compositionend", { bubbles: true, data: "نص" }),
        );
      });
      await check("🌊abنصcd");
      assert.deepEqual((await selection(a)).slice(0, 2), [6, 6]);

      // Independent scalar-array model with a right-affinity caret.
      let seed = 0x50cafe;
      const random = (n) => {
        seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
        return seed % n;
      };
      let model = Array.from("aa🌊سabc");
      await reset(model.join(""));
      for (let i = 0; i < 24; i++) {
        const writer = random(2),
          reader = 1 - writer;
        const caret = random(model.length + 1),
          start = random(model.length + 1);
        const count = Math.min(random(3), model.length - start);
        const inserted =
          ["a", "م", "🌊", "xy", ""][random(5)] || (count ? "" : "b");
        const units = (n) => model.slice(0, n).join("").length;
        await select(pages[reader], units(caret));
        await replace(
          pages[writer],
          units(start),
          units(start + count),
          inserted,
        );
        const length = Array.from(inserted).length;
        const next =
          caret < start ? caret : Math.max(start, caret - count) + length;
        model.splice(start, count, ...inserted);
        await check(model.join(""));
        for (const [p, index] of [
          [pages[reader], next],
          [pages[writer], start + length],
        ]) {
          assert.deepEqual(
            (await selection(p)).slice(0, 2),
            [units(index), units(index)],
            "step " + i,
          );
        }
      }
    },
  );
}

for (const engine of [chromium, firefox, webkit]) {
  test(
    engine.name() +
      " survives erased undo and silent sockets without duplicating edits",
    { timeout: 90000 },
    async (t) => {
      const server = await host();
      t.after(() => server.close());
      const browser = await engine.launch();
      t.after(() => browser.close());
      const pages = [await browser.newPage(), await browser.newPage()];
      const [a, b] = pages;
      const area = (p) => p.locator("#editorSurface");
      const synced = (p, text) =>
        p.waitForFunction(
          (expected) => {
            const el = document.querySelector("#editorSurface");
            const status = document.querySelector("#sharedStatus");
            return (
              el &&
              !el.readOnly &&
              el.value === expected &&
              status?.dataset.state === "synced" &&
              status.dataset.pending === "0"
            );
          },
          text,
          { timeout: 18000 },
        );
      const check = (text) => Promise.all(pages.map((p) => synced(p, text)));
      for (const [i, p] of pages.entries()) {
        await p.goto(server.links[i]);
        await synced(p, "");
        await area(p).focus();
      }
      // Writer 3 has no bootstrap node or earlier undo history. Its only
      // insertion is deleted remotely before it requests a real WASM undo.
      await b.keyboard.insertText("موج");
      await check("موج");
      await area(a).selectText();
      await a.keyboard.press("Backspace");
      await check("");
      const initial = server.connections(3);
      await b.keyboard.press("Control+z");
      await check("");
      await b.keyboard.insertText("kept");
      await check("kept");
      assert.equal(
        server.connections(3),
        initial,
        "empty undo must not restart the session",
      );

      // The old socket stays OPEN. First lose the entire offer, then lose
      // only the response after the server committed the second edit.
      let expected = "kept";
      for (const [mode, word] of [
        ["both", " one"],
        ["replies", " اثنان"],
      ]) {
        const count = server.connections(3);
        server.silence(3, mode);
        await b.keyboard.insertText(word);
        expected += word;
        await b
          .locator('#sharedStatus[data-pending="1"]')
          .waitFor({ timeout: 5000 });
        if (mode === "replies") await synced(a, expected);
        await check(expected);
        assert(
          server.connections(3) > count,
          "a new connection must have replaced the silent socket",
        );
      }
      await area(a).evaluate((el) =>
        el.setSelectionRange(el.value.length, el.value.length),
      );
      await a.keyboard.insertText("!");
      await check(expected + "!");
    },
  );
}

async function retryPair(t, engine, failWrites = 0) {
  const server = await host({ failWrites });
  t.after(() => server.close());
  const browser = await engine.launch();
  t.after(() => browser.close());
  const a = await browser.newPage(),
    b = await browser.newPage();
  if (failWrites) {
    // Hold acknowledgements while the UI queues a second edit against
    // temporary IDs. The worker and its real journal keep running.
    await b.addInitScript(() => {
      const Native = window.Worker;
      window.Worker = class extends Native {
        constructor(...args) {
          super(...args);
          const held = [];
          this.addEventListener("message", (event) => {
            if (!window.holdReplies) return;
            event.stopImmediatePropagation();
            held.push(event.data);
            if (event.data.retryEdit) window.retryReady = true;
          });
          window.releaseReplies = () => {
            window.holdReplies = false;
            for (const data of held.splice(0))
              this.dispatchEvent(new MessageEvent("message", { data }));
          };
        }
      };
    });
  }
  const synced = (page, text) =>
    page.waitForFunction(
      (expected) => {
        const status = document.querySelector("#sharedStatus");
        return (
          status?.dataset.state === "synced" &&
          status.dataset.pending === "0" &&
          document.querySelector("#editorSurface").value === expected
        );
      },
      text,
      { timeout: 24000 },
    );
  for (const [i, page] of [a, b].entries()) {
    page.setDefaultTimeout(10000);
    await page.goto(server.links[i]);
    await synced(page, "");
  }
  const area = b.locator("#editorSurface");
  await area.click();
  return { server, a, b, area, synced };
}

for (const engine of [chromium, firefox, webkit]) {
  for (const failures of [1, 2]) {
    test(
      engine.name() +
        " keeps a queued replacement and warns until saved after " +
        failures +
        " write failures",
      { timeout: 60000 },
      async (t) => {
        const { a, b, area, synced } = await retryPair(t, engine, failures);
        const warns = () =>
          b.evaluate(
            () =>
              !window.dispatchEvent(
                new Event("beforeunload", { cancelable: true }),
              ),
          );
        assert.equal(await warns(), false);
        await b.evaluate(() => {
          window.holdReplies = true;
        });
        await b.keyboard.insertText("x");
        await b.waitForFunction(() => window.retryReady);
        await area.selectText();
        await b.keyboard.insertText("y");
        assert.equal(await warns(), true);
        await b.evaluate(() => window.releaseReplies());
        const retry = b.locator('#sharedStatus[data-state="retry"] button');
        for (let attempt = 0; attempt < failures; attempt++) {
          await retry.waitFor();
          assert.equal(await area.inputValue(), "y");
          assert.equal(
            await warns(),
            true,
            "unsaved text must block navigation",
          );
          if (engine === chromium && attempt === 0) {
            const dialog = b.waitForEvent("dialog");
            await b.evaluate(() => {
              setTimeout(() => location.reload(), 0);
            });
            const prompt = await dialog;
            assert.equal(prompt.type(), "beforeunload");
            await prompt.dismiss();
            assert.equal(await area.inputValue(), "y");
          }
          await retry.click();
        }
        await Promise.all([synced(a, "y"), synced(b, "y")]);
        assert.equal(
          await warns(),
          false,
          "a durable edit no longer needs a warning",
        );
        await b.reload({ waitUntil: "domcontentloaded" });
        await synced(b, "y");
        assert.equal(await area.inputValue(), "y");
      },
    );
  }
  test(
    engine.name() +
      " lets a slow commit finish after a deadline and resets backoff",
    { timeout: 75000 },
    async (t) => {
      const { server, a, b, synced } = await retryPair(t, engine);
      server.delayOffers(3, 7500);
      // Both edits should time out once, then succeed on the second socket.
      // The first commit must reset the wait before the next offer.
      let text = "";
      for (const word of ["one", " two"]) {
        const count = server.connections(3);
        await b.keyboard.insertText(word);
        text += word;
        await Promise.all([synced(a, text), synced(b, text)]);
        assert.equal(server.connections(3), count + 1);
      }
    },
  );
}
