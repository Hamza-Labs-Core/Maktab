/** What somebody sees while a document changes: the canvas is looked at in every frame. */
import assert from "node:assert/strict";
import { type Page } from "playwright";

type Seen = {
  /** Something has been on the canvas. Before that it may be empty. */
  shown: boolean;
  frames: number;
  /** The frames in which nothing was on the canvas, and the size it had then. */
  empty: string[];
  /** The places and heights the canvas had on the page, in order. */
  boxes: string[];
  /** Pictures the worker sent, also those that were thrown away. */
  pictures: number;
  /** Milliseconds in which the canvas was empty, and from the last Enter to the last picture. */
  emptyFor: number;
  enterToPicture: number;
  stop: boolean;
};

/** Count the pictures of every worker. Before the page is opened. */
export async function countPictures(page: Page) {
  await page.addInitScript(() => {
    const all = window as unknown as { pictures: number };
    all.pictures = 0;
    addEventListener("keydown", ({ key }) => {
      if (key === "Enter") performance.mark("enter");
    }, true);
    const Original = window.Worker;
    window.Worker = class extends Original {
      constructor(url: string | URL, options?: WorkerOptions) {
        super(url, options);
        this.addEventListener("message", ({ data }) => {
          const values: unknown[] = data && typeof data === "object" ? Object.values(data) : [];
          if (values.some((value) => value instanceof ImageBitmap)) {
            all.pictures += 1;
            performance.mark("picture");
          }
        });
      }
    };
  });
}

/** Look at the canvas in every frame from now on, until `neverEmpty`. */
export async function watchFrames(page: Page) {
  await page.evaluate(() => {
    const all = window as unknown as { seen: Seen; pictures: number };
    const seen: Seen = { shown: false, frames: 0, empty: [], boxes: [], pictures: -(all.pictures ?? 0),
      emptyFor: 0, enterToPicture: 0, stop: false };
    all.seen = seen;
    const small = document.createElement("canvas");
    [small.width, small.height] = [64, 64];
    const context = small.getContext("2d", { willReadFrequently: true })!;
    let last = performance.now();
    const look = () => {
      const since = performance.now() - last;
      last += since;
      if (seen.stop) return;
      requestAnimationFrame(look);
      const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas");
      if (!canvas) return;
      const { top, height } = canvas.getBoundingClientRect();
      // An empty canvas has no colour at all, not even the white of the paper.
      context.clearRect(0, 0, 64, 64);
      if (canvas.width && canvas.height) context.drawImage(canvas, 0, 0, 64, 64);
      const { data } = context.getImageData(0, 0, 64, 64);
      let covered = 0;
      for (let p = 3; p < data.length; p += 4) covered += data[p]! > 0 ? 1 : 0;
      seen.shown ||= covered >= 32;
      if (!seen.shown) return;
      seen.frames += 1;
      const box = `${Math.round(top)}+${Math.round(height)}`;
      if (seen.boxes.at(-1) !== box) seen.boxes.push(box);
      if (covered >= 32) return;
      seen.empty.push(`${seen.frames}: ${canvas.width}x${canvas.height}`);
      seen.emptyFor += Math.round(since);
    };
    look();
  });
}

/** Stop looking, and say what was seen. */
export async function seenFrames(page: Page): Promise<Seen> {
  return page.evaluate(() => {
    const all = window as unknown as { seen: Seen; pictures: number };
    all.seen.stop = true;
    const at = (name: string) => performance.getEntriesByName(name).at(-1)?.startTime ?? 0;
    return {
      ...all.seen,
      pictures: all.seen.pictures + (all.pictures ?? 0),
      enterToPicture: Math.round(at("picture") - at("enter")),
    };
  });
}

/** Stop looking. No frame may have been empty. */
export async function neverEmpty(page: Page, what: string) {
  const seen = await seenFrames(page);
  assert.ok(seen.frames > 1, `${what}: ${seen.frames} frames`);
  assert.deepEqual(seen.empty, [], `${what}: empty frames of ${seen.frames}`);
}
