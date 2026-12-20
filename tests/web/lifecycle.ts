import { freemem, totalmem } from "node:os";
import type { Page } from "playwright";

const mib = (bytes: number) => Math.round(bytes / 1048576) + " MiB";

// Say on stderr when a page crashes or closes, or its browser disconnects, so a
// "Target page, context or browser has been closed" failure shows which one happened
// first and how much memory the runner had left.
export function watchLifecycle(page: Page, label: string) {
  const report = (what: string) => {
    const rss = mib(process.memoryUsage().rss);
    console.error("[lifecycle] " + label + " " + what + " at " + new Date().toISOString()
      + "; runner free " + mib(freemem()) + " of " + mib(totalmem()) + ", node rss " + rss);
  };
  page.on("crash", () => report("page crashed"));
  page.on("close", () => report("page closed"));
  page.context().browser()?.on("disconnected", () => report("browser disconnected"));
}
