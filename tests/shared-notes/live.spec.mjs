import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { chromium, firefox, webkit } from "playwright";
import { PNG } from "pngjs";
import { host } from "./host.mjs";

async function pictures(pages, name) {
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
  const both = new PNG({ width: width * 2, height });
  images.forEach((image, i) =>
    PNG.bitblt(image, both, 0, 0, width, height, i * width, 0),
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
      const matching = async (words) => {
        for (const page of pages) {
          await page.waitForFunction(
            (words) => {
              const text =
                document.querySelector("#editorSurface")?.value ?? "";
              return (
                document.querySelector("#sharedStatus")?.dataset.state ===
                  "synced" && words.every((word) => text.includes(word))
              );
            },
            words,
            { timeout: 18000 },
          );
        }
        const text = await value(a);
        assert.equal(await value(b), text);
        for (const word of words)
          assert.equal(text.split(word).length, 2, word);
        return text;
      };
      for (const page of pages) {
        page.setDefaultTimeout(12000);
        page.on("pageerror", (error) =>
          console.error(engine.name(), error.message),
        );
        page.on("console", (msg) => {
          if (msg.type() === "error")
            console.error(engine.name(), msg.text().slice(0, 180));
        });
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
        const offline = "كتبنا هذه الفقرة دون اتصال.\n\n";
        const online = "We followed the path along the sea.\n\n";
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
        await b.reload({ waitUntil: "domcontentloaded" });
        await b
          .locator('#sharedStatus[data-state="offline"][data-pending="1"]')
          .waitFor();
        assert.equal(await value(b), concurrent + kept + offline);
        if (engine === chromium) await pictures(pages, "offline");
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
        if (engine === chromium) {
          await pictures(pages, "dark");
          for (const page of pages) await page.locator("#themeToggle").click();
          await pictures(pages, "light");
        }
        // Use the existing save_plan and verify the exported document.
        const [file] = await Promise.all([
          a.waitForEvent("download"),
          a.locator("#btnSaveTop").click(),
        ]);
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
