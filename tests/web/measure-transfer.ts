/**
 * Transfer budget meter for Maktab Web (`S01-01`).
 *
 * Enforces:
 * - Cold interactive launcher <= 750 KiB (768,000 bytes) including ~136.9 KiB UI WOFF2
 * - Zero eager engine or document font pack requests on cold launcher
 * - Integrated cold first document <= 4 MiB (4,194,304 bytes)
 */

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

if (import.meta.url === `file://${process.argv[1]}` || process.argv[1]?.endsWith("measure-transfer.ts")) {
  const wasmPath = process.argv[2];
  if (wasmPath) {
    const files: TransferAsset[] = [
      { path: "/index.html", encodedBytes: gzipSizeOfFile("crates/maktab-web/index.html"), kind: "launcher" },
      { path: "/assets/style.css", encodedBytes: gzipSizeOfFile("crates/maktab-web/style.css"), kind: "launcher" },
      { path: "/manifest.json", encodedBytes: gzipSizeOfFile("workers/edge-gateway/public/manifest.json"), kind: "launcher" },
      { path: "/assets/maktab-web_bg.wasm", encodedBytes: gzipSizeOfFile(wasmPath), kind: "launcher" },
      { path: "/assets/fonts/ui-ar-en.woff2", encodedBytes: UI_WOFF2_BUDGET_BYTES, kind: "ui-font" },
    ];
    const report = evaluateLauncherBudget(files);
    console.log(JSON.stringify({ report, assets: files }, null, 2));
    if (!report.ok) {
      process.exit(1);
    }
  }
}
