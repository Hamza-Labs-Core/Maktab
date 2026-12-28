/**
 * Shared pieces of the tests of diagrams, scene, scene-drag, scene-look and scene-sharp: the files, the
 * staged gateway behind a local transport, and helpers for the page of the editor.
 */

import assert from "node:assert/strict";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { type TestContext } from "node:test";
import { gzipSync } from "node:zlib";
import { type Browser, type BrowserContextOptions, type Download, type Page, type BrowserType } from "playwright";
import { CANONICAL_HOST, handleRequest } from "../../workers/edge-gateway/src/index.ts";
import { num } from "./scene-kit.ts";

export const dir = "workers/edge-gateway/public";
const manifest = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
const trapSource = readFileSync(new URL("./fixtures/trap.mjs", import.meta.url), "utf8");
export const portsDrawio = readFileSync(new URL("./fixtures/ports.drawio", import.meta.url));

export const INERT_REMOTE_SVG = Buffer.from(
  `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180">
    <rect x="10" y="10" width="300" height="160" fill="#dbeafe"/>
    <image href="https://tracker.invalid/pixel.png" x="20" y="20" width="40" height="40"/>
  </svg>`,
  "utf8",
);

export const SCRIPT_SVG = Buffer.from(
  `<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100">
    <script>window.__xss = 1</script>
    <rect x="0" y="0" width="200" height="100" fill="#fee2e2"/>
  </svg>`,
  "utf8",
);

/** Three pages of boxes joined by bent lines: fine to draw, too many for the editing tools to list. */
export function largeDrawio(): Buffer {
  const bends = `<Array as="points">${'<mxPoint x="5" y="9"/>'.repeat(12)}</Array>`;
  const pages = Array.from({ length: 3 }, (_, p) => {
    const cells = Array.from({ length: 500 }, (_, i) =>
      `<mxCell id="n${i}" value="${i}" style="rounded=0;html=1;" vertex="1" parent="1"><mxGeometry x="${(i % 25) * 70}" y="${Math.floor(i / 25) * 50}" width="60" height="40" as="geometry"/></mxCell>`
      + `<mxCell id="e${i}" value="" style="rounded=0;html=1;" edge="1" parent="1" source="n${i}" target="n${(i + 1) % 500}"><mxGeometry relative="1" as="geometry">${bends}</mxGeometry></mxCell>`,
    ).join("");
    return `<diagram id="p${p}" name="p${p}"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>${cells}</root></mxGraphModel></diagram>`;
  }).join("");
  return Buffer.from(`<mxfile>${pages}</mxfile>`, "utf8");
}

/** Four boxes with the same words, regular and bold, in Latin and in Arabic. */
export function boldDrawio(color = ""): Buffer {
  const box = (i: number, text: string, bold: number) =>
    `<mxCell id="b${i}" value="${text}" style="rounded=0;html=1;fontSize=32;fontStyle=${bold};fillColor=#EEF2FF;${color && `fontColor=${color};`}" vertex="1" parent="1"><mxGeometry x="${40 + (i % 2) * 320}" y="${40 + Math.floor(i / 2) * 140}" width="280" height="100" as="geometry"/></mxCell>`;
  const boxes = ["Contract", "عقد الموافقة"].flatMap((text, i) => [box(2 * i, text, 0), box(2 * i + 1, text, 1)]);
  return Buffer.from(`<mxfile><diagram id="p" name="p"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>${boxes.join("")}</root></mxGraphModel></diagram></mxfile>`, "utf8");
}

/** Two pages: one box on the first, three on the second. */
export function twoPageDrawio(): Buffer {
  const box = (id: string, x: number) =>
    `<mxCell id="${id}" value="${id}" style="rounded=0;html=1;" vertex="1" parent="1"><mxGeometry x="${x}" y="40" width="80" height="50" as="geometry"/></mxCell>`;
  const page = (name: string, ids: string[]) =>
    `<diagram id="${name}" name="${name}"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>${ids.map((id, i) => box(id, 40 + i * 120)).join("")}</root></mxGraphModel></diagram>`;
  return Buffer.from(`<mxfile>${page("Plan", ["a"])}${page("خطة", ["b", "c", "d"])}</mxfile>`, "utf8");
}

// Rosoom's editing limits (rosoom_core::edit), in UTF-8 bytes and cells.
const MAX_SESSION_TEXT_BYTES = 1024 * 1024;
const MAX_LABEL_BYTES = 4096;
const MAX_CELLS_PER_PAGE = 24_000;

/** Leave about 2 KiB for page names and edits on Plan. A short correction fits,
 * but a 4,000-byte draft exceeds the session limit while fitting in one label. */
export function nearlyFullDrawio(): Buffer {
  const page = (name: string, texts: string[]) => {
    const cells = texts.map((text, i) =>
      `<mxCell id="${name}${i}" value="${text}" style="rounded=0;html=1;" vertex="1" parent="1"><mxGeometry x="${40 + (i % 5) * 160}" y="${60 + Math.floor(i / 5) * 90}" width="120" height="60" as="geometry"/></mxCell>`);
    return `<diagram id="${name}" name="${name}"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>${cells.join("")}</root></mxGraphModel></diagram>`;
  };
  // The web summary includes full labels for the first 512 nodes on each page.
  // Keep the filler past that cutoff so the summary fits its 256 KiB frame.
  const summaryNodes = Array<string>(512).fill("");
  const notes = MAX_SESSION_TEXT_BYTES - 2048;
  const texts = Array.from({ length: Math.ceil(notes / MAX_LABEL_BYTES) }, (_, i) =>
    "w".repeat(Math.min(MAX_LABEL_BYTES, notes - i * MAX_LABEL_BYTES)));
  return Buffer.from(`<mxfile>${page("Plan", ["one", "two", "three"])}${page("Notes", [...summaryNodes, ...texts])}</mxfile>`, "utf8");
}

/** One page with more boxes than the drawing tools read at once. */
export function hugeDrawio(): Buffer {
  const cells = Array.from({ length: MAX_CELLS_PER_PAGE + 1 }, (_, i) =>
    `<mxCell id="n${i}" value="" style="rounded=0;html=1;" vertex="1" parent="1"><mxGeometry x="${(i % 100) * 30}" y="${Math.floor(i / 100) * 30}" width="20" height="20" as="geometry"/></mxCell>`,
  ).join("");
  return Buffer.from(`<mxfile><diagram id="big" name="big"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>${cells}</root></mxGraphModel></diagram></mxfile>`, "utf8");
}

export async function serve(t: TestContext) {
  const state = { served: [] as Array<{ path: string; bytes: number }>, traps: [] as number[] };
  const server = createServer(async (req, res) => {
    const reqPath = req.url!;
    let injected = false;
    const response = await handleRequest(new Request("https://" + CANONICAL_HOST + reqPath, { method: req.method }), {
      ASSETS: {
        async fetch(request) {
          const asset = new URL(request.url).pathname;
          let raw = readFileSync(join(dir, asset));
          if (asset === manifest.workers.rosoom && state.traps.length) {
            injected = true;
            const after = String(state.traps.shift());
            raw = Buffer.concat([raw, Buffer.from("\n" + trapSource.replace('"__TRAP_AFTER__"', after))]);
          }
          if (asset.endsWith(".woff2") || asset.endsWith(".bin")) return new Response(raw);
          return new Response(gzipSync(raw, { level: 9 }), { headers: { "content-encoding": "gzip" } });
        },
      },
    });
    const body = Buffer.from(await response.arrayBuffer());
    const headers = Object.fromEntries(response.headers);
    if (injected) headers["cache-control"] = "no-store";
    if (reqPath !== "/favicon.ico") state.served.push({ path: reqPath, bytes: body.length });
    res.writeHead(response.status, headers);
    res.end(body);
  });
  server.listen(0, "127.0.0.1");
  t.after(() => server.close());
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  return { state, origin: "http://127.0.0.1:" + address.port };
}

export async function openApp(browser: Browser, origin: string, forceRgba = false, screen: BrowserContextOptions = {}) {
  const context = await browser.newContext({
    locale: "en-US",
    viewport: { width: 1440, height: 1100 },
    reducedMotion: "reduce",
    acceptDownloads: true,
    ...screen,
  });
  const page = await context.newPage();
  const log: string[] = [];
  const external: string[] = [];
  const errors: string[] = [];
  page.on("console", msg => log.push(msg.text()));
  page.on("pageerror", err => errors.push(err.message));
  page.on("request", request => {
    if (new URL(request.url()).origin !== origin) external.push(request.url());
  });
  if (forceRgba) {
    await page.addInitScript(() => {
      Object.defineProperty(window, "OffscreenCanvas", { configurable: true, writable: true, value: undefined });
    });
  }
  await page.goto(origin);
  await page.locator("#btnOpenMain").waitFor();
  return { context, page, log, external, errors };
}

export async function setLang(page: Page, lang: string) {
  if ((await page.evaluate(() => document.documentElement.lang)) !== lang) {
    await page.locator('#langToggle[data-lang="' + lang + '"]').click();
  }
  await page.waitForFunction(l => document.documentElement.lang === l, lang);
}

export async function closeDoc(page: Page) {
  await page.locator("#btnCloseDoc").click();
  await page.locator("#btnOpenTop:focus").waitFor();
}

/** Close a file with changes that are not saved: the page asks first. */
export async function discardDoc(page: Page) {
  const asks = page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"]');
  await page.locator("#btnCloseDoc").click();
  await asks.locator(".btn-primary").click();
  await page.locator("#btnOpenTop:focus").waitFor();
  assert.equal(await asks.count(), 0);
}

export async function readDownload(download: Download): Promise<Buffer> {
  const stream = await download.createReadStream();
  assert.ok(stream, "expected download stream");
  const chunks: Buffer[] = [];
  for await (const chunk of stream) {
    chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
  }
  return Buffer.concat(chunks);
}

export function assertSceneTelemetryRedacted(log: string[]) {
  const joined = log.join("\n");
  assert.doesNotMatch(
    joined,
    /مُدْخَل A → ٢|بداية A|الخطوة ٢|tracker\.invalid|ports\.drawio|window\.__xss/,
  );
  const telemetry = log.filter(line => line.startsWith("{") && line.includes('"event"'));
  assert.ok(telemetry.length > 0, "expected structured telemetry lines");
  for (const line of telemetry) {
    assert.doesNotMatch(line, /RuntimeError|unreachable|\/assets\/|\.js:\d+/);
    for (const value of Object.values(JSON.parse(line))) {
      assert.ok(typeof value === "number" || (typeof value === "string" && value.length <= 64), line);
    }
  }
}

export const SCENE = {
  list: '#rosoomOutlineList [data-target-kind="node"] button', box: "#rosoomSelectionOverlay", at: "data-node-", app: "rosoom",
} as const;

/** Opens ports.drawio in `engine` for editing, with its first box selected. */
export function portsOpener(engine: BrowserType) {
  return async (t: TestContext) => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const app = await openApp(browser, origin);
    const open = '#rosoomEditor[data-rosoom-nodes="2"]';
    const load = async (buffer: Buffer = portsDrawio, nodes = 2) => {
      await app.page.locator("#fileInput").setInputFiles({
        name: "ports.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer,
      });
      await app.page.locator(`#rosoomEditor[data-rosoom-nodes="${nodes}"]`).waitFor();
      await app.page.locator('#rosoomOutlineList [data-target-kind="node"] button').first().click();
      await app.page.locator("#rosoomEditText:enabled").waitFor();
    };
    await load();
    return { ...app, open, load };
  };
}

export const EDGE = '#rosoomOutlineList [data-target-kind="edge"] button';
export const WORDS = Object.fromEntries((["en", "ar"] as const).map(lang =>
  [lang, JSON.parse(readFileSync(`crates/maktab-web/locales/${lang}.json`, "utf8")) as Record<string, string>]));
export const diagramRev = (page: Page) => num(page, "#rosoomEditor", "data-rosoom-rev");
export const isDiagramRev = (page: Page, rev: number) => page.waitForFunction(
  rev => Number(document.querySelector("#rosoomEditor")?.getAttribute("data-rosoom-rev")) === rev, rev);
/** The control or button `id` holds `want`. */
export const holds = (page: Page, id: string, want: string) => page.waitForFunction(([id, want]) => {
  const el = document.getElementById(id!) as HTMLInputElement | null;
  return (el?.getAttribute("aria-pressed") ?? el?.value) === want;
}, [id, want] as const).catch(async (cause: Error) => {
  const seen = await page.evaluate(() => [...document.querySelectorAll("#shapeLook [id]")].map(el =>
    `${el.id}=${el.getAttribute("aria-pressed") ?? (el as HTMLInputElement).value ?? el.textContent}`));
  throw new Error(`${id} is not ${want}: ${seen.join("; ")}`, { cause });
});
export const paint = async (page: Page, id: string, color: string) => {
  await page.locator("#" + id).fill(color);
  await page.locator("#" + id).dispatchEvent("change");
};
export const typeWidth = async (page: Page, width: string) => {
  await page.locator("#shapeLineWidth").click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type(width);
};
