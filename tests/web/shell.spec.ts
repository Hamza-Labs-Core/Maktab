import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, it } from "node:test";
import {
  COLD_DOCUMENT_BUDGET_BYTES,
  LAUNCHER_BUDGET_BYTES,
  UI_WOFF2_BUDGET_BYTES,
  evaluateColdDocumentBudget,
  evaluateLauncherBudget,
} from "./measure-transfer.ts";

describe("Maktab Web shell golden RTL/LTR, CSP hygiene, and transfer gates", () => {
  it("matches golden RTL/LTR labels for `تَقْرِير Q4 ٢٠٢٦.docx` and exact locale key parity", () => {
    const golden = JSON.parse(
      readFileSync(new URL("./fixtures/shell-rtl.json", import.meta.url), "utf8"),
    );
    const ar = JSON.parse(
      readFileSync(new URL("../../crates/maktab-web/locales/ar.json", import.meta.url), "utf8"),
    );
    const en = JSON.parse(
      readFileSync(new URL("../../crates/maktab-web/locales/en.json", import.meta.url), "utf8"),
    );

    assert.deepEqual(Object.keys(ar).sort(), Object.keys(en).sort());
    assert.equal(golden.sampleFilename, "تَقْرِير Q4 ٢٠٢٦.docx");
    assert.equal(ar.openFile, golden.locales.ar.openFile);
    assert.equal(ar.saveCopy, golden.locales.ar.saveCopy);
    assert.equal(ar.keepEditing, golden.locales.ar.keepEditing);
    assert.equal(ar.toastDownloadOffered, golden.locales.ar.downloadOffered);
    assert.equal(ar.statusRecovered, golden.locales.ar.editsRestored);
    assert.equal(en.openFile, golden.locales.en.openFile);
    assert.equal(en.saveCopy, golden.locales.en.saveCopy);
    assert.equal(en.keepEditing, golden.locales.en.keepEditing);
    assert.equal(en.toastDownloadOffered, golden.locales.en.downloadOffered);
    assert.equal(en.statusRecovered, golden.locales.en.editsRestored);
  });

  it("keeps index.html and style.css strictly self-hosted with zero third-party CDNs or beacons", () => {
    const html = readFileSync(
      new URL("../../crates/maktab-web/index.html", import.meta.url),
      "utf8",
    );
    const css = readFileSync(
      new URL("../../crates/maktab-web/style.css", import.meta.url),
      "utf8",
    );
    const appRs = readFileSync(
      new URL("../../crates/maktab-web/src/app.rs", import.meta.url),
      "utf8",
    );

    for (const forbidden of [
      "fonts.googleapis.com",
      "fonts.gstatic.com",
      "cloudflareinsights.com",
      "cdn.",
      "http://",
    ]) {
      assert.ok(!html.includes(forbidden), `index.html contains forbidden ref: ${forbidden}`);
      assert.ok(!css.includes(forbidden), `style.css contains forbidden ref: ${forbidden}`);
      assert.ok(!appRs.includes(forbidden), `app.rs contains forbidden ref: ${forbidden}`);
    }

    // Verify self-hosted visual tokens, logical properties, bidi isolation, and noopener links.
    assert.ok(html.includes('lang="ar" dir="rtl"'));
    assert.ok(html.includes('name="referrer" content="no-referrer"'));
    assert.ok(css.includes("--bg-paper: #f8f5f8"));
    assert.ok(css.includes("--ink: #381424"));
    assert.ok(css.includes("--accent-rose: #bc7599"));
    assert.ok(css.includes(".skip-link"));
    assert.ok(appRs.includes("<bdi>"));
    assert.ok(appRs.includes('rel="noopener noreferrer"'));
    assert.ok(appRs.includes('referrerpolicy="no-referrer"'));
  });

  it("enforces <=750 KiB launcher budget, zero eager engines, and fails on 4 MiB + 1 byte fixture", () => {
    // Valid cold launcher with UI WOFF2 reserve passes.
    const okLauncher = evaluateLauncherBudget([
      { path: "/", encodedBytes: 1200, kind: "launcher" },
      { path: "/assets/style.css", encodedBytes: 4200, kind: "launcher" },
      { path: "/assets/maktab-web_bg.wasm", encodedBytes: 240_000, kind: "launcher" },
      { path: "/assets/fonts/ui-ar-en.woff2", encodedBytes: UI_WOFF2_BUDGET_BYTES, kind: "ui-font" },
    ]);
    assert.equal(okLauncher.ok, true);
    assert.ok(okLauncher.totalBytes <= LAUNCHER_BUDGET_BYTES);

    // Eager engine loaded on cold launcher fails immediately.
    const eagerEngine = evaluateLauncherBudget([
      { path: "/", encodedBytes: 1200, kind: "launcher" },
      { path: "/assets/nosos.wasm", encodedBytes: 100_000, kind: "engine" },
    ]);
    assert.equal(eagerEngine.ok, false);
    assert.ok(eagerEngine.violations.some((v) => v.includes("eager non-launcher")));

    // Exactly 4 MiB cold document passes; 4 MiB + 1 byte fails in the meter.
    const atLimit = evaluateColdDocumentBudget([
      { path: "/assets/maktab-web_bg.wasm", encodedBytes: 300_000, kind: "launcher" },
      { path: "/assets/fonts/ui-ar-en.woff2", encodedBytes: UI_WOFF2_BUDGET_BYTES, kind: "ui-font" },
      { path: "/assets/packs/base-doc-pack.br", encodedBytes: 382_976, kind: "doc-font-pack" },
      {
        path: "/assets/nosos.wasm",
        encodedBytes: COLD_DOCUMENT_BUDGET_BYTES - 300_000 - UI_WOFF2_BUDGET_BYTES - 382_976,
        kind: "engine",
      },
    ]);
    assert.equal(atLimit.ok, true);
    assert.equal(atLimit.totalBytes, COLD_DOCUMENT_BUDGET_BYTES);

    const overByOneByte = evaluateColdDocumentBudget([
      { path: "/assets/maktab-web_bg.wasm", encodedBytes: 300_000, kind: "launcher" },
      { path: "/assets/fonts/ui-ar-en.woff2", encodedBytes: UI_WOFF2_BUDGET_BYTES, kind: "ui-font" },
      { path: "/assets/packs/base-doc-pack.br", encodedBytes: 382_976, kind: "doc-font-pack" },
      {
        path: "/assets/nosos.wasm",
        encodedBytes: COLD_DOCUMENT_BUDGET_BYTES - 300_000 - UI_WOFF2_BUDGET_BYTES - 382_976 + 1,
        kind: "engine",
      },
    ]);
    assert.equal(overByOneByte.ok, false);
    assert.equal(overByOneByte.totalBytes, COLD_DOCUMENT_BUDGET_BYTES + 1);
    assert.ok(overByOneByte.violations.some((v) => v.includes("exceeds")));
  });
});
