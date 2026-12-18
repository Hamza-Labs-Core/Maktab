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
    "ui-ar-en.woff2", "gelasio.woff2", "inter.woff2"]);
  const results: TransferAsset[] = [
    { path: "/", encodedBytes: gzipSizeOfFile(join(dir, "index.html")), kind: "launcher" },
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

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const assets = stagedLauncher(process.argv[2] ?? "workers/edge-gateway/public");
  const report = evaluateLauncherBudget(assets);
  console.log(JSON.stringify({ report, assets }, null, 2));
  if (!report.ok) process.exitCode = 1;
}
