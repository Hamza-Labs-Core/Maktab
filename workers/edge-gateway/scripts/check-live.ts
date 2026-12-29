/**
 * Checks the published preview against the staged files it was published from:
 * the page, every asset in the manifest with its hash and content type, and the
 * security headers. It also checks that the website still has its own address.
 *
 * node --experimental-strip-types check-live.ts <staged directory> <website index.html>
 */

import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { CANONICAL_HOST, PAGE_CACHE_CONTROL, STRICT_CSP, type ReleaseManifest } from "../src/shell.ts";

export const WEBSITE_URL = "https://maktab.hamzalabs.dev/";
export type Get = (url: string) => Promise<Response>;

const sha = (data: Uint8Array) => createHash("sha256").update(data).digest("hex");
// Ask the way a browser does: Cloudflare adds scripts only to pages it sends to browsers.
export const BROWSER_HEADERS = {
  "User-Agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Safari/537.36",
  "Accept": "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
  "Accept-Language": "en-US,en;q=0.9",
};
const getLive: Get = url => fetch(url, {
  headers: BROWSER_HEADERS, redirect: "manual", signal: AbortSignal.timeout(30_000),
});

/** Everything wrong with the published preview; empty when it serves the staged files. */
export async function checkShell(dir: string, get: Get = getLive): Promise<string[]> {
  const problems: string[] = [];
  const manifest: ReleaseManifest = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
  for (const [path, entry] of Object.entries(manifest.assets)) {
    const expect = (what: string, actual: unknown, wanted: unknown) => {
      if (actual !== wanted) problems.push(`${path}: ${what} is ${actual}, expected ${wanted}`);
    };
    try {
      const response = await get(`https://${CANONICAL_HOST}${path}`);
      const body = new Uint8Array(await response.arrayBuffer());
      expect("status", response.status, 200);
      // The hash below covers any change to the page. This shows what was added, such as a script.
      if (path === "/") {
        const staged = new Set(readFileSync(join(dir, "index.html"), "utf8").split("\n"));
        for (const line of new TextDecoder().decode(body).split("\n")) {
          if (!staged.has(line)) problems.push(`/: not in the staged page: ${line.replace(/\r$/, "").slice(0, 300)}`);
        }
      }
      // The page and the manifest have no hash in the manifest: compare the staged files.
      expect("SHA-256", sha(body), entry.sha256 ?? sha(readFileSync(join(dir, path === "/" ? "index.html" : path))));
      for (const [name, wanted] of [
        ["content-type", entry.contentType],
        ["cache-control", path === "/" ? PAGE_CACHE_CONTROL
          : entry.immutable ? "public, max-age=31536000, immutable" : "no-cache"],
        ["content-security-policy", STRICT_CSP],
        ["referrer-policy", "no-referrer"],
        ["x-content-type-options", "nosniff"],
        ["x-robots-tag", "noindex"],
        ["set-cookie", null],
      ] as const) {
        expect(name, response.headers.get(name), wanted);
      }
    } catch (error) {
      problems.push(`${path}: ${error}`);
    }
  }
  return problems;
}

/** Everything wrong with the website's address; empty when it serves the website. */
export async function checkWebsite(websiteHtml: string, get: Get = getLive): Promise<string[]> {
  const title = /<title>[^<]+<\/title>/.exec(websiteHtml)?.[0];
  if (!title) throw Error("The website page has no title to look for");
  try {
    const response = await get(WEBSITE_URL);
    const html = await response.text();
    if (response.status === 200 && html.includes(title) && !html.includes("maktab-manifest-sha256")) return [];
    return [`${WEBSITE_URL} does not serve the website (status ${response.status})`];
  } catch (error) {
    return [`${WEBSITE_URL}: ${error}`];
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [, , dir, websitePage] = process.argv;
  if (!dir || !websitePage) throw Error("Expected the staged directory and the website page");
  const websiteHtml = readFileSync(websitePage, "utf8");
  // The first publish also waits for the address and its certificate.
  const attempts = 40;
  for (let attempt = 1; ; attempt++) {
    const problems = [...await checkShell(dir), ...await checkWebsite(websiteHtml)];
    if (problems.length === 0) break;
    console.log(`Attempt ${attempt} of ${attempts}: ${problems.length} problem(s), first: ${problems[0]}`);
    if (attempt === attempts) {
      for (const problem of problems) console.log(`::error::${problem}`);
      process.exit(1);
    }
    await new Promise(done => setTimeout(done, 15_000));
  }
  console.log(`https://${CANONICAL_HOST} serves the staged files, and ${WEBSITE_URL} still serves the website.`);
}
