import assert from "node:assert/strict";
import { test } from "node:test";
import type { Browser, BrowserType, CDPSession, Page } from "playwright";
import { buildRandomInputXlsx } from "./fixtures/generate-sparse.ts";
import { openApp, openSheet, serve, settled, XLSX_MIME } from "./jadawel-kit.ts";

/** Small generator with a fixed seed (mulberry32), so a failing run can be repeated. */
function seeded(seed: number) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

type Step =
  | { kind: "key"; key: string }
  | { kind: "type"; text: string }
  | { kind: "paste"; text: string }
  | { kind: "cell"; row: number; col: number }
  | { kind: "canvas"; x: number; y: number }
  | { kind: "tab"; sheet: number }
  | { kind: "name"; addr: string }
  // Text the way people type it in Arabic and with accents: the one-key لا, a dead key
  // and an input method. Chromium is driven at the key level, the others by their text.
  | { kind: "lam" }
  | { kind: "dead" }
  | { kind: "ime"; text: string };

const GRID_KEYS = [
  "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Tab", "Shift+Tab", "Enter", "Shift+Enter",
  "Shift+ArrowDown", "Shift+ArrowRight", "Control+ArrowDown", "Control+ArrowRight",
  "Control+ArrowUp", "Control+ArrowLeft", "Home", "End", "Delete", "Backspace", "F2", "Escape",
  "Control+d", "Control+z", "Control+y", "Control+Home",
];
// Keys that leave the caret where it is: a key that moves it in text that is still on
// its way keeps the draft open on purpose, which a slow run would not do.
const EDITOR_KEYS = ["Enter", "Tab", "Shift+Enter", "Shift+Tab", "Escape", "Backspace", "Delete"];
const LETTERS = "ab12345 xy";

async function sheetState(page: Page) {
  return page.evaluate(() => {
    const cells: string[] = [];
    for (let r = 0; r < 12; r++) {
      for (let c = 0; c < 9; c++) {
        cells.push(document.querySelector(`#grid-cell-r${r}-c${c}`)?.textContent ?? "-");
      }
    }
    const wrap = document.querySelector("#sheetInlineEditorWrap");
    return {
      active: document.querySelector("#jadawelWorkspace")?.getAttribute("data-sheet-active"),
      sheet: document.querySelector("#sheetTabs .sheet-tab.active")?.getAttribute("data-sheet-tab"),
      editor: wrap?.classList.contains("open")
        ? (document.querySelector("#sheetInlineEditor") as HTMLInputElement).value
        : null,
      refused: document.querySelector("#sheetRefusedText")?.textContent ?? null,
      cells,
    };
  });
}

async function editorOpen(page: Page) {
  return page.evaluate(() => document.querySelector("#sheetInlineEditorWrap")?.classList.contains("open") ?? false);
}

const cdpSessions = new WeakMap<Page, CDPSession>();
async function cdpOf(page: Page): Promise<CDPSession | null> {
  if (page.context().browser()?.browserType().name() !== "chromium") return null;
  let session = cdpSessions.get(page);
  if (!session) {
    session = await page.context().newCDPSession(page);
    cdpSessions.set(page, session);
  }
  return session;
}

async function play(page: Page, step: Step) {
  switch (step.kind) {
    case "lam": {
      const cdp = await cdpOf(page);
      if (!cdp) return page.keyboard.type("لا");
      await cdp.send("Input.dispatchKeyEvent", { type: "keyDown", key: "لا", code: "KeyB", text: "لا", unmodifiedText: "لا", windowsVirtualKeyCode: 66 });
      return cdp.send("Input.dispatchKeyEvent", { type: "keyUp", key: "لا", code: "KeyB", windowsVirtualKeyCode: 66 });
    }
    case "dead": {
      const cdp = await cdpOf(page);
      if (!cdp) return page.keyboard.type("é");
      await cdp.send("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "Dead", code: "Quote", windowsVirtualKeyCode: 222 });
      await cdp.send("Input.dispatchKeyEvent", { type: "keyUp", key: "Dead", code: "Quote", windowsVirtualKeyCode: 222 });
      await cdp.send("Input.dispatchKeyEvent", { type: "keyDown", key: "é", code: "KeyE", text: "é", windowsVirtualKeyCode: 69 });
      return cdp.send("Input.dispatchKeyEvent", { type: "keyUp", key: "é", code: "KeyE", windowsVirtualKeyCode: 69 });
    }
    case "ime": {
      const cdp = await cdpOf(page);
      if (!cdp) return page.keyboard.insertText(step.text);
      await cdp.send("Input.imeSetComposition", { text: step.text.slice(0, 1), selectionStart: 1, selectionEnd: 1 });
      return cdp.send("Input.insertText", { text: step.text });
    }
    case "key":
      return page.keyboard.press(step.key);
    case "type":
      return page.keyboard.type(step.text);
    case "paste":
      return page.evaluate((text) => {
        const data = new DataTransfer();
        data.setData("text/plain", text);
        const target = document.activeElement ?? document.body;
        const paste = new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true });
        // Firefox has no `clipboardData` option and would send an empty paste.
        if (paste.clipboardData?.getData("text/plain") !== text) {
          Object.defineProperty(paste, "clipboardData", { value: data });
        }
        if (paste.clipboardData?.getData("text/plain") !== text) throw new Error("the paste carries no text");
        target.dispatchEvent(paste);
      }, step.text);
    case "cell":
      if (await page.locator("#sheetGridMode").getAttribute("aria-pressed") === "false") {
        await page.locator("#sheetGridMode").click();
      }
      return page.locator(`#grid-cell-r${step.row}-c${step.col}`).click();
    case "canvas": {
      const canvas = page.locator("#enginePanel canvas").first();
      const box = await canvas.boundingBox();
      assert.ok(box);
      return canvas.dispatchEvent("click", { clientX: box.x + step.x, clientY: box.y + step.y });
    }
    case "tab":
      await page.locator(`#sheetTabs [data-sheet-tab="${step.sheet}"]`).click();
      return page.locator("#jadawelGrid").focus();
    case "name":
      await page.locator("#sheetNameBox").fill(step.addr);
      return page.locator("#sheetNameBox").press("Enter");
  }
}

/** Open the random-input workbook in a page whose worker messages can be held back. */
async function openSlowable(browser: Browser, origin: string) {
  const opened = await openApp(browser, origin, false);
  await opened.page.close();
  const page = await opened.context.newPage();
  const errors: string[] = [];
  page.on("pageerror", (err) => errors.push(err.message));
  // Every message to the worker leaves `__delay` ms after the one before it, in order.
  await page.addInitScript(() => {
    const w = window as unknown as { __delay: number };
    w.__delay = 0;
    const post = Worker.prototype.postMessage;
    let last = 0;
    const queue: Array<() => void> = [];
    const flush = () => {
      const next = queue.shift();
      if (next) next();
    };
    Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
      const at = Math.max(performance.now() + w.__delay, last);
      last = at;
      const send = () => (post as (...a: unknown[]) => void).apply(this, args);
      if (queue.length === 0 && at <= performance.now()) {
        send();
      } else {
        queue.push(send);
        setTimeout(flush, Math.max(0, at - performance.now()));
      }
    } as typeof Worker.prototype.postMessage;
  });
  await page.goto(origin);
  await page.locator("#btnOpenMain").waitFor();
  await openSheet(page, "random-input.xlsx", XLSX_MIME, randomInputXlsx);
  await page.locator("#jadawelGrid").focus();
  await settled(page);
  return { page, errors };
}

const randomInputXlsx = buildRandomInputXlsx();

export function registerRandomInput(engine: BrowserType) {
  const name = engine.name();
  // Seed 31337, burst 0 opens with these steps: E2 clicked right after the table view opens,
  // then text pasted. Opening the table view resizes the picture, so the worker sends another
  // view and the cells are replaced. On a slow runner that can fall between the button going
  // down and up; the click is then lost and the text goes into A1. Resizing the window while
  // the button is down gives the same replacement every time.
  test(
    name + " Jadawel: a cell pressed while the grid is replaced is still the one that gets the text (seed 31337)",
    async (t) => {
      const { origin } = await serve(t);
      const browser = await engine.launch();
      t.after(() => browser.close());
      const { page, errors } = await openSlowable(browser, origin);
      const text = (cell: string) => page.locator("#grid-cell-" + cell).textContent();
      const first = await text("r0-c0");
      await page.locator("#sheetGridMode").click();
      await settled(page);
      // The focus is elsewhere, so the press has to bring it to the grid.
      await page.locator("#sheetNameBox").focus();
      const pressed = await page.locator("#grid-cell-r1-c4").elementHandle();
      assert.ok(pressed);
      const box = await pressed.boundingBox();
      assert.ok(box);
      await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
      await page.mouse.down();
      await page.setViewportSize({ width: 1000, height: 700 });
      // The case under test: the element that took the press is gone before the release.
      await page.waitForFunction((el) => !el.isConnected, pressed);
      await page.mouse.up();
      await settled(page);
      const focus = () => page.evaluate(() => document.activeElement?.id);
      assert.equal(await focus(), "jadawelGrid");
      assert.equal(await page.locator("#jadawelWorkspace").getAttribute("data-sheet-active"), "E2");
      await play(page, { kind: "paste", text: "4a1" });
      await play(page, { kind: "key", key: "Enter" });
      await settled(page);
      const label = async () => `focus on ${await focus()}: ${JSON.stringify(await sheetState(page))}`;
      assert.equal(await text("r1-c4"), "4a1", await label());
      assert.equal(await text("r0-c0"), first);
      // Real keys go to the next cell down.
      await page.keyboard.type("b7");
      await page.keyboard.press("Enter");
      await settled(page);
      assert.equal(await text("r2-c4"), "b7", await label());
      assert.deepEqual(errors, []);
    },
  );

  test(
    name + " Jadawel: a tap, a drag, Shift+click and a double click on the table's cells",
    async (t) => {
      const { origin } = await serve(t);
      const browser = await engine.launch();
      t.after(() => browser.close());
      const context = await browser.newContext({
        locale: "en-US",
        viewport: { width: 1440, height: 1100 },
        reducedMotion: "reduce",
        hasTouch: true,
      });
      const page = await context.newPage();
      const errors: string[] = [];
      page.on("pageerror", (err) => errors.push(err.message));
      await page.goto(origin);
      await page.locator("#btnOpenMain").waitFor();
      await openSheet(page, "random-input.xlsx", XLSX_MIME, randomInputXlsx);
      await page.locator("#sheetGridMode").click();
      await settled(page);
      const cell = (row: number, col: number) => page.locator(`#grid-cell-r${row}-c${col}`);
      const active = () => page.locator("#jadawelWorkspace").getAttribute("data-sheet-active");
      const selected = (row: number, col: number) => cell(row, col).getAttribute("aria-selected");

      await cell(5, 4).tap();
      await settled(page);
      assert.equal(await active(), "E6");

      // The table has no selection by dragging: the pressed cell alone is selected.
      const from = await cell(5, 1).boundingBox();
      const to = await cell(7, 3).boundingBox();
      assert.ok(from && to);
      await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
      await page.mouse.down();
      await page.mouse.move(to.x + to.width / 2, to.y + to.height / 2, { steps: 4 });
      await page.mouse.up();
      await settled(page);
      assert.equal(await active(), "B6");
      assert.equal(await selected(7, 3), "false");

      await cell(7, 3).click({ modifiers: ["Shift"] });
      await settled(page);
      assert.equal(await active(), "B6");
      for (const [row, col] of [[5, 1], [6, 2], [7, 3]]) assert.equal(await selected(row, col), "true");
      assert.equal(await selected(7, 4), "false");

      await cell(6, 4).dblclick();
      await settled(page);
      assert.equal(await active(), "E7");
      assert.ok(await editorOpen(page));
      assert.deepEqual(errors, []);
    },
  );

  test(
    name + " Jadawel: random keys, clicks and pastes with a slow worker end as the same input given slowly",
    async (t) => {
      const { origin } = await serve(t);
      const browser = await engine.launch();
      t.after(() => browser.close());
      for (const seed of [20261220, 7, 31337, 4242, 90210]) {
        const random = seeded(seed);
        function pick<T>(items: readonly T[]): T {
          return items[Math.floor(random() * items.length)];
        }
        const word = () => Array.from({ length: 1 + Math.floor(random() * 3) }, () => pick([...LETTERS])).join("").trim() || "a";
        const slow = await openSlowable(browser, origin);
        const fast = await openSlowable(browser, origin);
        // Sheets whose view may have scrolled, and the sheet shown.
        const scrolled = new Set<number>();
        const played: Step[][] = [];
        let sheetShown = 1;
        for (let burst = 0; burst < 3; burst++) {
          // Steps are chosen while the slow run plays them, so each fits the state it meets.
          const steps: Step[] = [];
          let clicksSafe = !scrolled.has(sheetShown);
          for (let n = 0; n < 14; n++) {
            const open = await editorOpen(slow.page);
            const roll = random();
            let step: Step;
            if (roll < 0.34) step = { kind: "key", key: pick(open ? EDITOR_KEYS : GRID_KEYS) };
            else if (roll < 0.52) step = { kind: "type", text: word() };
            else if (roll < 0.58) step = pick<Step>([{ kind: "lam" }, { kind: "dead" }, { kind: "ime", text: pick(["中文", "日本", "가"]) }]);
            else if (roll < 0.66) step = { kind: "paste", text: word() };
            else if (roll < 0.76 && clicksSafe) {
              const cells = await slow.page.evaluate(() =>
                Array.from(document.querySelectorAll("#jadawelGrid .sheet-a11y-cell"))
                  .map((el) => ({
                    row: Number(el.getAttribute("data-row")),
                    col: Number(el.getAttribute("data-col")),
                  }))
                  .filter((c) => c.row < 8 && c.col < 7),
              );
              const chosen = pick(cells);
              step = { kind: "cell", row: chosen.row, col: chosen.col };
            }
            else if (roll < 0.86 && clicksSafe) step = { kind: "canvas", x: 80 + Math.floor(random() * 380), y: 30 + Math.floor(random() * 190) };
            else if (roll < 0.92) step = { kind: "tab", sheet: 1 + Math.floor(random() * 2) };
            else step = { kind: "name", addr: pick(["A1", "B3", "C3", "D2", "F2", "E6"]) };
            steps.push(step);
            await play(slow.page, step);
            await settled(slow.page);
            const at = await slow.page.evaluate(() => document.querySelector("#jadawelWorkspace")?.getAttribute("data-sheet-active") ?? "A1");
            const match = /^([A-Z]+)(\d+)$/.exec(at);
            const far = !match || match[1].length > 1 || match[1] > "H" || Number(match[2]) > 14;
            // A click lands on the cell the earlier steps lead to, also after a sheet change.
            // Once the view has scrolled the fast run may show another picture: no clicks then.
            if (step.kind === "tab") {
              sheetShown = step.sheet;
              clicksSafe = !scrolled.has(sheetShown);
            }
            if (far) {
              scrolled.add(sheetShown);
              clicksSafe = false;
            }
          }
          played.push(steps);
          // The same steps, as fast as the keyboard goes, with every worker message held back.
          await fast.page.evaluate(() => { (window as unknown as { __delay: number }).__delay = 70; });
          for (const step of steps) await play(fast.page, step);
          await fast.page.evaluate(() => { (window as unknown as { __delay: number }).__delay = 0; });
          await settled(fast.page);
          const label = `seed ${seed}, burst ${burst}: ${JSON.stringify(steps)}`;
          assert.deepEqual(await sheetState(fast.page), await sheetState(slow.page), label);
          // Next burst from A1, with any open entry entered.
          for (const run of [slow, fast]) {
            await run.page.locator("#jadawelGrid").focus();
            await run.page.keyboard.press("Control+Home");
            await settled(run.page);
          }
          assert.deepEqual(await sheetState(fast.page), await sheetState(slow.page), label + " after Ctrl+Home");
          scrolled.delete(sheetShown);
        }
        // Both sheets hold the same.
        for (const sheet of [1, 2]) {
          for (const run of [slow, fast]) {
            await play(run.page, { kind: "tab", sheet });
            await settled(run.page);
          }
          assert.deepEqual(await sheetState(fast.page), await sheetState(slow.page), `seed ${seed}, sheet ${sheet}: ${JSON.stringify(played)}`);
        }
        assert.deepEqual(slow.errors, []);
        assert.deepEqual(fast.errors, []);
        await slow.page.context().close();
        await fast.page.context().close();
      }
    },
  );
}
