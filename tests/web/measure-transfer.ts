/**
 * Transfer budget meter for Maktab Web (`S01-01`).
 *
 * Enforces:
 * - Cold interactive launcher <= 750 KiB (768,000 bytes) including ~136.9 KiB UI WOFF2
 * - Zero eager engine or document font pack requests on cold launcher
 * - Integrated cold first document <= 4 MiB (4,194,304 bytes)
 */

import { createHash } from "node:crypto";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { readFileSync } from "node:fs";
import { gzipSync } from "node:zlib";

export const LAUNCHER_BUDGET_BYTES = 750 * 1024; // 768,000 bytes
export const UI_WOFF2_BUDGET_BYTES = Math.round(136.9 * 1024); // 140,186 bytes
export const COLD_DOCUMENT_BUDGET_BYTES = 4 * 1024 * 1024; // 4,194,304 bytes

export interface TransferAsset {
  readonly path: string;
  readonly encodedBytes: number;
  readonly kind: "launcher" | "ui-font" | "engine" | "doc-font-pack";
}

export interface BudgetReport {
  readonly ok: boolean;
  readonly totalBytes: number;
  readonly limitBytes: number;
  readonly violations: readonly string[];
}

export function evaluateLauncherBudget(assets: readonly TransferAsset[]): BudgetReport {
  const violations: string[] = [];
  let totalBytes = 0;

  for (const asset of assets) {
    if (asset.encodedBytes < 0 || !Number.isFinite(asset.encodedBytes)) {
      violations.push(`invalid encoded size for ${asset.path}`);
      continue;
    }
    if (asset.kind === "engine" || asset.kind === "doc-font-pack") {
      violations.push(`eager non-launcher asset forbidden on cold home: ${asset.path}`);
    }
    totalBytes += asset.encodedBytes;
  }

  if (totalBytes > LAUNCHER_BUDGET_BYTES) {
    violations.push(
      `launcher transfer ${totalBytes} bytes exceeds ${LAUNCHER_BUDGET_BYTES} byte gate`,
    );
  }

  return {
    ok: violations.length === 0,
    totalBytes,
    limitBytes: LAUNCHER_BUDGET_BYTES,
    violations,
  };
}

export function evaluateColdDocumentBudget(assets: readonly TransferAsset[]): BudgetReport {
  const violations: string[] = [];
  let totalBytes = 0;
  let engineCount = 0;

  for (const asset of assets) {
    if (asset.encodedBytes < 0 || !Number.isFinite(asset.encodedBytes)) {
      violations.push(`invalid encoded size for ${asset.path}`);
      continue;
    }
    if (asset.kind === "engine") {
      engineCount += 1;
    }
    totalBytes += asset.encodedBytes;
  }

  if (engineCount > 1) {
    violations.push(`expected at most one engine for cold document, got ${engineCount}`);
  }
  if (totalBytes > COLD_DOCUMENT_BUDGET_BYTES) {
    violations.push(
      `cold document transfer ${totalBytes} bytes exceeds ${COLD_DOCUMENT_BUDGET_BYTES} byte gate`,
    );
  }

  return {
    ok: violations.length === 0,
    totalBytes,
    limitBytes: COLD_DOCUMENT_BUDGET_BYTES,
    violations,
  };
}

export function gzipSizeOfFile(filePath: string): number {
  const raw = readFileSync(filePath);
  return gzipSync(raw, { level: 9 }).byteLength;
}

export function stagedLauncher(dir: string): TransferAsset[] {
  const manifest = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
  const expected = new Set(["style.css", "maktab-web.js", "launcher.js", "maktab-web_bg.wasm",
    "ui-ar-en.woff2", "icon.svg"]);
  const results: TransferAsset[] = [
    // The page is sent with no-transform, so nothing compresses it on the way.
    { path: "/", encodedBytes: readFileSync(join(dir, "index.html")).length, kind: "launcher" },
    { path: "/manifest.json", encodedBytes: gzipSizeOfFile(join(dir, "manifest.json")), kind: "launcher" },
  ];
  for (const path of manifest.launcher) {
    const match = /^\/assets\/([a-z0-9_-]+)\.([a-f0-9]{12})\.([a-z0-9]+)$/.exec(path);
    if (!match || !expected.delete(match[1] + "." + match[3])) throw Error("Unexpected eager asset: " + path);
    const file = join(dir, path);
    const bytes = readFileSync(file);
    const sha = createHash("sha256").update(bytes).digest("hex");
    if (sha !== manifest.assets[path].sha256 || !sha.startsWith(match[2])) throw Error("Digest mismatch: " + path);
    const font = path.endsWith(".woff2");
    results.push({ path, encodedBytes: font ? bytes.length : gzipSizeOfFile(file), kind: font ? "ui-font" : "launcher" });
  }
  if (expected.size) throw Error("Missing launcher assets: " + [...expected].join(", "));
  return results;
}

export const WORKER_ENGINES = ["nosos", "wathaeq", "jadawel", "rosoom", "shara2e7"] as const;

/**
 * The lazy assets one engine needs for a cold first document: its pinned module graph
 * and its font packs: Base for all, and the bold font for diagrams, slides and sheets. Throws when a worker reaches outside its own graph, when a
 * digest does not match or when a lazy asset is listed as part of the launcher.
 */
export function stagedDocument(dir: string, engine: string): TransferAsset[] {
  const manifest = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
  const entry: string | undefined = manifest.workers?.[engine];
  if (!entry) throw Error("No staged worker for " + engine);
  const digestOf = (path: string) => createHash("sha256").update(readFileSync(join(dir, path))).digest("hex");
  const pinned = (path: string) => {
    const match = /^\/assets\/[a-z0-9_-]+\.([a-f0-9]{12})\.[a-z0-9]+$/.exec(path);
    const sha = digestOf(path);
    if (!match || manifest.assets[path]?.sha256 !== sha || !sha.startsWith(match[1])) throw Error("Digest mismatch: " + path);
    if (manifest.launcher.includes(path)) throw Error("Lazy asset in the launcher: " + path);
    return path;
  };
  // Follow every pinned asset reference from the entry module.
  const graph = new Set<string>();
  const pending = [entry];
  while (pending.length) {
    const path = pinned(pending.pop()!);
    if (graph.has(path)) continue;
    graph.add(path);
    if (!path.endsWith(".js")) continue;
    const text = readFileSync(join(dir, path), "utf8");
    for (const [found] of text.matchAll(/\/assets\/[A-Za-z0-9_.-]+/g)) pending.push(found);
  }
  for (const path of graph) {
    for (const other of WORKER_ENGINES) {
      if (other !== engine && path.includes(other)) throw Error(engine + " worker reaches " + path);
    }
  }
  if (![...graph].some(path => path.endsWith(".wasm"))) throw Error("Worker has no WASM: " + engine);
  const code = [...graph].reduce((total, path) => total + gzipSizeOfFile(join(dir, path)), 0);
  const assets: TransferAsset[] = [{ path: entry, encodedBytes: code, kind: "engine" }];
  const wanted = ["jadawel", "rosoom", "shara2e7"].includes(engine) ? ["base", "weights"] : ["base"];
  for (const pack of manifest.packs ?? []) {
    if (!wanted.includes(pack.id)) continue;
    const bytes = readFileSync(join(dir, pinned(pack.path)));
    if (bytes.length !== pack.brLen || digestOf(pack.path) !== pack.brSha256 ||
        !pack.path.startsWith(`/assets/pack-${pack.id}.` + pack.brSha256.slice(0, 12))) {
      throw Error("Pack does not match its manifest entry: " + pack.path);
    }
    // Already Brotli-9 inside the container, so the transfer is the file itself.
    assets.push({ path: pack.path, encodedBytes: bytes.length, kind: "doc-font-pack" });
  }
  if (assets.length !== 1 + wanted.length) throw Error("Expected exactly these packs: " + wanted.join(", "));
  return assets;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const dir = process.argv[2] ?? "workers/edge-gateway/public";
  const assets = stagedLauncher(dir);
  const report = evaluateLauncherBudget(assets);
  console.log(JSON.stringify({ report, assets }, null, 2));
  if (!report.ok) process.exitCode = 1;
  const manifest = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
  if (Object.keys(manifest.workers ?? {}).length) {
    for (const engine of WORKER_ENGINES) {
      const document = stagedDocument(dir, engine);
      const cold = evaluateColdDocumentBudget([...assets, ...document]);
      console.log(JSON.stringify({ engine, cold, document }, null, 2));
      if (!cold.ok) process.exitCode = 1;
    }
  }
}
