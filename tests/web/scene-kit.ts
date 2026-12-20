import type { Page } from "playwright";

/** One rounded number the selection box carries, such as `data-node-x`. */
export async function num(page: Page, selector: string, attr: string): Promise<number> {
  return Number(await page.locator(selector).getAttribute(attr));
}

/** Wait until `attr` of `selector` is `value`, give or take `slack`. */
export async function waitNum(page: Page, selector: string, attr: string, value: number, slack = 2) {
  await page.waitForFunction(
    ([sel, name, want, off]) => {
      const raw = document.querySelector(sel as string)?.getAttribute(name as string);
      return raw != null && Math.abs(Number(raw) - (want as number)) <= (off as number);
    },
    [selector, attr, value, slack] as const,
  ).catch(async err => {
    const now = await page.locator(selector).getAttribute(attr).catch(() => null);
    throw new Error(`${selector} ${attr} is ${now}, expected ${value}`, { cause: err });
  });
}

/** Drag from the middle of `selector` by CSS pixels, holding `keys`. */
export async function dragBy(
  page: Page,
  selector: string,
  dx: number,
  dy: number,
  { keys = [], button = "left", release = true }: { keys?: string[]; button?: "left" | "right"; release?: boolean } = {},
) {
  await page.locator(selector).scrollIntoViewIfNeeded();
  const box = await page.locator(selector).boundingBox();
  if (!box) throw new Error("nothing to drag at " + selector);
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  for (const key of keys) await page.keyboard.down(key);
  await page.mouse.down({ button });
  await page.mouse.move(x + dx, y + dy, { steps: 5 });
  if (release) await page.mouse.up({ button });
  for (const key of keys) await page.keyboard.up(key);
}

/** The name of each handle and the tooltip it points to, for both to be compared. */
export async function handleNames(page: Page, overlay: string) {
  return page.locator(overlay + " button").evaluateAll(buttons =>
    buttons.map(b => ({
      id: b.id,
      label: b.getAttribute("aria-label") ?? "",
      tip: document.getElementById(b.getAttribute("data-tip") ?? "")?.querySelector(".tip-text")?.textContent ?? null,
    })));
}
