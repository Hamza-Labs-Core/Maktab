import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, sep } from "node:path";
import { describe, it } from "node:test";
import { gzipSync } from "node:zlib";
import {
  COLD_DOCUMENT_BUDGET_BYTES,
  LAUNCHER_BUDGET_BYTES,
  UI_WOFF2_BUDGET_BYTES,
  evaluateColdDocumentBudget,
  evaluateLauncherBudget,
} from "./measure-transfer.ts";
import { withoutFolders } from "../../scripts/web/cargo-flags.mjs";
import { dropClasses, dropImports } from "../../scripts/web/drop-unused.mjs";
import { checkRelease, simdIn } from "../../scripts/web/no-simd.mjs";
import { shorten, sized, toLeb } from "../../scripts/web/shorten-imports.mjs";
import { alikeOrder, alikeOrders, reorder, shortCallOrder, smallestSorted, sortFunctions } from "../../scripts/web/sort-functions.mjs";
import { crateOf, functionSizes, sizeList } from "../../scripts/web/wasm-sizes.mjs";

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
    const shellViewsRs = readFileSync(
      new URL("../../crates/maktab-web/src/shell_views.rs", import.meta.url),
      "utf8",
    );
    const shellRs = appRs + "\n" + shellViewsRs;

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
      assert.ok(
        !shellViewsRs.includes(forbidden),
        `shell_views.rs contains forbidden ref: ${forbidden}`,
      );
    }

    // Verify self-hosted visual tokens, logical properties, bidi isolation, and noopener links.
    assert.ok(html.includes('lang="ar" dir="rtl"'));
    assert.ok(html.includes('name="referrer" content="no-referrer"'));
    // Maktab design-language tokens: dark by default, light on data-theme, Maktab accent.
    assert.ok(css.includes("--bg-page: #1a1d23"));
    assert.ok(css.includes("--ink-primary: #f5f7fa"));
    assert.ok(css.includes("--accent-maktab: #6d8ef0"));
    assert.ok(css.includes("--radius: 6px"));
    assert.match(css, /html\[data-theme="light"\] \{[^}]*--bg-page: #f5f7fa[^}]*--ink-primary: #111827/);
    assert.match(css, /\.titlebar \{[^}]*height: 40px/);
    assert.doesNotMatch(css, /margin-left|margin-right|padding-left|padding-right/);
    assert.ok(css.includes(".skip-link"));
    assert.ok(shellRs.includes("<bdi>"));
    assert.ok(
      shellRs.includes('rel="noopener noreferrer"') ||
        shellRs.includes('"rel", "noopener noreferrer"'),
    );
    assert.ok(
      shellRs.includes('referrerpolicy="no-referrer"') ||
        shellRs.includes('"referrerpolicy", "no-referrer"'),
    );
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

const source = (path: string) => readFileSync(new URL("../../" + path, import.meta.url), "utf8");

/** A module with one part for each kind and content. */
const moduleOf = (...parts: Array<[number, Buffer]>) => Buffer.concat([
  Buffer.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0]),
  ...parts.flatMap(([kind, content]) => [Buffer.from([kind]), sized(content)]),
]);
const listOf = (...entries: Buffer[]) => Buffer.concat([toLeb(entries.length), ...entries]);
const named = (name: string, ...rest: number[]) => Buffer.concat([sized(Buffer.from(name)), Buffer.from(rest)]);
const noArguments = listOf(Buffer.from([0x60, 0, 0]));

it("leaves the classes that nothing uses out of the launcher, and only them", () => {
  const classes = ["IntoUnderlyingByteSource", "IntoUnderlyingSink", "IntoUnderlyingSource"];
  const given = ["memory_grow", ...classes.flatMap(name => {
    const low = name.toLowerCase();
    return [`__wbg_${low}_free`, `${low}_cancel`];
  }), "main"];
  const module = moduleOf([1, noArguments], [3, listOf(Buffer.from([0]))],
    [7, listOf(...given.map(name => named(name, 0, 0)))], [10, listOf(sized(Buffer.from([0, 0x0b])))]);
  const script = `/* first */
${classes.map((name, at) => `${at ? "" : "/**\n * A stream.\n */\n"}export class ${name} {
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_${name.toLowerCase()}_free(ptr, 0);
    }
}
if (Symbol.dispose) ${name}.prototype[Symbol.dispose] = ${name}.prototype.free;
`).join("\n")}
/** Kept. */
export class Other {
}
${classes.map(name => `const ${name}Finalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_${name.toLowerCase()}_free(ptr, 1));
`).join("")}last();
`;
  const [text, made] = dropClasses(script, module);
  assert.equal(text.replace(/\n+/g, "\n"), "/* first */\n/** Kept. */\nexport class Other {\n}\nlast();\n");
  assert.deepEqual(WebAssembly.Module.exports(new WebAssembly.Module(made)).map(({ name }) => name), ["memory_grow", "main"]);
  // Something that uses one of them stops the build, and so does one that is not there.
  assert.throws(() => dropClasses(script + "new IntoUnderlyingSink();\n", module), /Still used: new IntoUnderlyingSink/);
  assert.throws(() => dropClasses(text, module), /0 times in the script: class IntoUnderlyingByteSource/);
  assert.throws(() => dropClasses(script, made), /Not in the module: IntoUnderlyingByteSource/);
});

it("leaves out what the launcher does not take from its script any more", () => {
  const module = moduleOf([1, noArguments], [2, listOf(
    ...["__wbg_a_1", "__wbg_c_3"].map(name => Buffer.concat([named("./m.js"), named(name, 0, 0)])))]);
  const entry = (name: string) => `        ${name}: function(arg0) {
            if (arg0) {
                ${name}();
            }
        },
`;
  const caught = `        __wbg_d_4: function() { return handleError(function (arg0) {
            arg0.d();
        }, arguments); },
`;
  const script = (...entries: string[]) => `    const import0 = {
        __proto__: null,
${entries.join("")}    };
    return import0;
`;
  const [a, b, c] = ["__wbg_a_1", "__wbg_b_2", "__wbg_c_3"].map(entry);
  assert.equal(dropImports(script(a!, b!, caught, c!), module), script(a!, c!));
  assert.equal(dropImports(script(a!, c!), module), script(a!, c!));
  assert.throws(() => dropImports("        __wbg_b_2: function() {\n", module), /without an end/);
});

it("lists what the launcher consists of", () => {
  const body = (nothing: number) => sized(Buffer.from([0, ...Array(nothing).fill(1), 0x0b]));
  const names = ["taken", "maktab_web[1f]::app::run", "<core[2e]::option::Option<leptos[3d]::View>>::map"];
  const module = moduleOf([1, noArguments], [2, listOf(Buffer.concat([named("./m.js"), named("x", 0, 0)]))],
    [3, listOf(Buffer.from([0]), Buffer.from([0]))], [10, listOf(body(3), body(200))],
    [0, Buffer.concat([named("name"), Buffer.from([1]),
      sized(listOf(...names.map((name, at) => Buffer.concat([toLeb(at), named(name)]))))])]);
  assert.deepEqual(functionSizes(module), [[names[2], 202], [names[1], 5]]);
  assert.deepEqual(names.map(crateOf), ["other", "maktab_web", "leptos"]);
  assert.match(sizeList(module), /^Crates\n +202  leptos\n +5  maktab_web\n\nFunctions\n +202  <core/);
});

it("keeps region acronyms identical across Serde and both deployed catalogs", () => {
  const schema = source("crates/maktab-web/src/locale.rs");
  for (const code of ["SA", "EU", "US", "AE"]) {
    const key = "region" + code;
    assert.ok(schema.includes('#[serde(rename = "' + key + '")]'));
    for (const lang of ["ar", "en"]) {
      assert.ok(JSON.parse(source("crates/maktab-web/locales/" + lang + ".json"))[key]);
    }
  }
});

it("keeps browser state local to Leptos and recovery separate from the normal save path", () => {
  const app = source("crates/maktab-web/src/app.rs");
  const browser = source("crates/maktab-web/src/browser.rs");
  assert.match(app, /use wasm_bindgen_futures::spawn_local/);
  assert.doesNotMatch(app, /Rc<|RefCell|close_document\(true\)/);
  assert.match(app, /let supervisor = StoredValue::new_local/);
  assert.match(app, /let save_plan = Memo::new/);
  assert.match(app, /let save_enabled =\s*move \|\|[\s\S]*?save_plan\.get\(\)/);
  assert.equal(app.match(/!save_enabled\(\)/g)?.length, 1);
  assert.match(app, /id="btnSaveTop"\s+disabled=live\(move \|\| !save_enabled\(\)\)\s/);
  // `live` only boxes the closure it is given.
  assert.match(app, /fn live<T>\(value: impl Fn\(\) -> T \+ Send \+ Sync \+ 'static\) -> Live<T> \{\s*Box::new\(value\)\s*\}/);
  assert.match(app, /if cmd == CommandId::SaveCopy \{\s*return untrack\(save_enabled\)/);
  // `keep` only holds the closure it is given.
  assert.match(app, /fn keep<F: 'static>\(closure: F\) -> &'static F \{\s*Box::leak\(Box::new\(closure\)\)\s*\}/);
  assert.match(app, /let trigger_save_copy = keep\(move \|\|[\s\S]*?match save_plan\.get_untracked\(\)/);
  assert.doesNotMatch(app, /id="btnSaveDoc"/);
  assert.match(app, /if !enabled\(CommandId::SaveCopy\)/);
  assert.match(app, /prepare_recovery_copy\(\)/);
  assert.match(app, /node_ref=restart_ref/);
  assert.match(app, /restart_ref\.get\(\)[\s\S]*?button\.focus\(\)/);
  assert.match(app, /on_restart_recovery[\s\S]*?manual_restart\(\)[\s\S]*?mark_session_recovered\(generation\)[\s\S]*?restore_focus\(\)/);
  assert.match(app, /node_ref=recovery_save_ref/);
  assert.match(browser, /on_cleanup\(move \|\| downloads\.clear\(\)\)/);
  assert.match(browser, /set_timeout\([\s\S]*?revoke_object_url\(&url\)/);
  assert.match(browser, /slice_with_f64_and_f64\(0\.0, 64\.0\)/);
  assert.match(browser, /!win\.is_secure_context\(\)/);
  assert.doesNotMatch(browser, /console::|unsafe\s*\{/);
});

it("preserves WASM features until binding generation and strips worker metadata afterwards", () => {
  for (const job of ["web", "edge"]) {
    const workflow = source(".github/workflows/" + job + ".yml").replace(/\r\n/g, "\n");
    assert.match(workflow.split("\njobs:")[0], /^  CARGO_PROFILE_WASM_RELEASE_STRIP: none$/m);
  }
  const workers = source("scripts/web/build-workers.mjs");
  assert.match(workers, /run\("wasm-bindgen".*--remove-name-section.*--remove-producers-section/);
  assert.match(workers, /"--strip-target-features"/);
  // Each worker gets its short names together with its own script, and only after that is measured.
  assert.match(workers, /shorten\(glue, best\)[\s\S]*writeFileSync\(script, text\);\s*writeFileSync\(path, named\);/);
  assert.match(source(".github/workflows/edge.yml"), /wasm-bindgen .*--remove-name-section.*--remove-producers-section/);
});

it("leaves the folders of the libraries out of a worker, and ends no flag that somebody has set for cargo", () => {
  // Folders of their own, so that it does not matter where this repository is.
  const at = (...parts: string[]) => [sep === "\\" ? "C:" : "", ...parts].join(sep);
  const home = at("cache"), work = at("work"), me = at("me");
  const named = (folder: string) => [
    `--remap-path-prefix=${[folder, "registry", "src"].join(sep)}=r`, `--remap-path-prefix=${[folder, "git", "checkouts"].join(sep)}=g`];
  const flags = named(home);
  const encoded = (env: Record<string, string>) => {
    const made: Record<string, string> = withoutFolders({ CARGO_HOME: home, ...env }, work, me);
    const { CARGO_ENCODED_RUSTFLAGS: list, ...rest } = made, { CARGO_ENCODED_RUSTFLAGS: _, ...before } = env;
    assert.deepEqual(rest, { CARGO_HOME: home, ...before });
    return list.split("\x1f");
  };
  // Cargo looks at these two first, also if they are empty, and the first one can have a space in a flag.
  assert.deepEqual(encoded({ RUSTFLAGS: " -D  warnings", CARGO_BUILD_RUSTFLAGS: "-Cother" }), [...flags, "-D", "warnings"]);
  assert.deepEqual(encoded({ CARGO_ENCODED_RUSTFLAGS: '--cfg\x1fa="b c"', RUSTFLAGS: "-Dwarnings" }), [...flags, "--cfg", 'a="b c"']);
  for (const name of ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"]) assert.deepEqual(encoded({ [name]: "" }), flags, name);
  // A name that somebody has given to one of these folders, or to all of them, counts: the compiler takes the last one that fits.
  const renamed = (list: string[], path: string) => {
    for (const flag of list.toReversed()) {
      const [, from, to] = /^--remap-path-prefix=(.*)=(.*)$/.exec(flag) ?? [];
      if (from !== undefined && (path === from || path.startsWith(from + sep))) return to + path.slice(from.length);
    }
    return path;
  };
  const library = at("cache", "registry", "src", "one", "lib.rs"), checkout = at("cache", "git", "checkouts", "two", "lib.rs");
  const given = `--remap-path-prefix=${at("cache", "registry", "src")}=vendor`;
  for (const env of [{ RUSTFLAGS: given }, { CARGO_ENCODED_RUSTFLAGS: given }]) {
    assert.equal(renamed(encoded(env), library), ["vendor", "one", "lib.rs"].join(sep));
    assert.equal(renamed(encoded(env), checkout), ["g", "two", "lib.rs"].join(sep));
  }
  assert.equal(renamed(encoded({ RUSTFLAGS: `--remap-path-prefix=${home}=all` }), checkout), ["all", "git", "checkouts", "two", "lib.rs"].join(sep));
  // Without those two, the files of cargo can have flags for the target or for each build, as a text or as a list,
  // and names of their own in them. Then nothing is added, in the environment or as an argument.
  for (const env of [{}, { CARGO_BUILD_RUSTFLAGS: "-Dwarnings" }, { CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS: given }]) {
    const set = { CARGO_HOME: home, ...env };
    assert.equal(withoutFolders(set, work, me), set);
  }
  // A relative folder begins where cargo is started. Without one it is the usual one. Each can have a space.
  const listed = (env: Record<string, string>, folder = work) =>
    (withoutFolders({ RUSTFLAGS: "", ...env }, folder, me) as Record<string, string>).CARGO_ENCODED_RUSTFLAGS.split("\x1f");
  assert.deepEqual(listed({ CARGO_HOME: ".cargo-cache" }), named(at("work", ".cargo-cache")));
  assert.deepEqual(listed({ CARGO_HOME: ".cargo-cache" }, at("Work Projects", "Maktab")), named(at("Work Projects", "Maktab", ".cargo-cache")));
  for (const none of [{}, { CARGO_HOME: "" }]) assert.deepEqual(listed(none), named(at("me", ".cargo")));
  const workers = source("scripts/web/build-workers.mjs");
  assert.match(workers, /const cargoEnv = withoutFolders\(\);/);
  assert.match(workers, /run\("cargo", \["build"[^;]*\], cargoEnv\);/);
  assert.doesNotMatch(workers, /build\.rustflags/);
  // The builds that are measured and published have the flags in the environment.
  assert.match(source(".github/workflows/web.yml").replace(/\r\n/g, "\n").split("\njobs:")[0], /^  RUSTFLAGS: /m);
});

it("builds the two largest workers for size, except what draws and hashes", () => {
  // The script builds as soon as it is loaded, so the list is read from its text.
  const list = source("scripts/web/build-workers.mjs").match(/const FAST = (\{[\s\S]*?\n\});/)?.[1];
  assert.ok(list, "the crates that are built for speed");
  const fast: Record<string, string[]> = Function(`"use strict"; return (${list});`)();
  assert.deepEqual(Object.keys(fast).sort(), ["jadawel", "nosos", "rosoom", "shara2e7", "wathaeq"]);
  for (const engine of ["jadawel", "shara2e7"]) {
    assert.deepEqual(fast[engine], ["tiny-skia", "tiny-skia-path", "sha2"], engine);
  }
  // A large worker gets smaller. The limit for a first document does not get larger.
  assert.equal(COLD_DOCUMENT_BUDGET_BYTES, 4_194_304);
});

it("initializes each CI database with explicit authentication", () => {
  for (const job of ["ci", "edge"]) {
    const workflow = source(".github/workflows/" + job + ".yml");
    const services = workflow.split("image: postgres:").slice(1);
    assert.ok(services.length);
    for (const service of services) {
      const config = service.split("ports:")[0];
      assert.match(config, /POSTGRES_INITDB_ARGS: .*--auth=scram-sha-256/);
      assert.doesNotMatch(config, /POSTGRES_HOST_AUTH_METHOD: trust/);
    }
  }
});

it("pins setup and artifact actions to releases with a Node 24 runtime", () => {
  const minimum = new Map([
    ["actions/setup-node", 6], ["actions/setup-java", 5], ["gradle/actions/setup-gradle", 5],
    ["actions/upload-artifact", 6], ["actions/download-artifact", 7],
  ]);
  for (const job of ["ci", "mobile", "web", "edge"]) {
    for (const line of source(".github/workflows/" + job + ".yml").split(/\r?\n/)) {
      const action = line.match(/uses: ([\w/-]+)@/)?.[1];
      if (!action || !minimum.has(action)) continue;
      const release = line.match(/@[a-f0-9]{40} # v(\d+)/);
      assert.ok(release && Number(release[1]) >= minimum.get(action)!, line);
    }
  }
});

it("runs the lockfile-matched web build, complete transfer gate and browser suite in CI", () => {
  const workflow = source(".github/workflows/web.yml").replace(/\r\n/g, "\n");
  assert.match(source("deny.toml"), /"BSL-1\.0"/);
  const licenses = source("deny.toml").replace(/#.*/g, "");
  assert.match(licenses, /\[licenses\]\s+allow\s*=\s*\[[^\]]*"CC0-1\.0"/);
  assert.match(workflow, /wasm-shell-budget:\s+runs-on: ubuntu-24\.04\s/);
  assert.match(workflow, /playwright@1\.66\.0\s/);
  assert.match(workflow, /Cargo\.lock.*wasm-bindgen/);
  assert.match(workflow, /wasm-bindgen-cli --locked --version "=\$VERSION"/);
  const order = ["target/wasm32-unknown-unknown/wasm-release/maktab-web.wasm",
    "stage-release.ts target/web-bindgen", "measure-transfer.ts workers/edge-gateway/public",
    "scripts/ci/install-browsers.sh ${{ matrix.browser }}", "tests/web/browser.spec.ts"];
  // The required check needs the build, every browser and the editor of a region, also when one was skipped.
  const gate = workflow.slice(workflow.indexOf("  wasm-shell-budget:"), workflow.indexOf("  web-shell-build:"));
  assert.match(gate, /needs: \[web-shell-build, web-browser-tests, regional-editor\]\s+if: \$\{\{ always\(\) \}\}/);
  assert.ok(gate.includes('[ "$BUILD" = success ] && [ "$TESTS" = success ] && [ "$REGION" = success ]'));
  assert.ok(gate.includes("REGION: ${{ needs.regional-editor.result }}"));
  // Each browser test runs in exactly one job: Chromium takes all the others leave.
  for (const line of ["browser: chromium\n            filter: --test-skip-pattern=/firefox|webkit/i\n",
    "browser: firefox\n            filter: --test-name-pattern=/firefox/i\n",
    "browser: webkit\n            filter: --test-name-pattern=/webkit/i\n"]) {
    assert.ok(workflow.includes(line), "missing browser job " + line);
  }
  const suite = workflow.split("\n").find(line => line.includes("tests/web/browser.spec.ts"))!;
  for (const file of readdirSync(new URL(".", import.meta.url)).filter(name => name.endsWith(".spec.ts"))) {
    if (file === "shell.spec.ts") continue;
    const listed = file.startsWith("jadawel-random-") ? "jadawel-random-*.spec.ts" : file;
    assert.ok(suite.includes("tests/web/" + listed), file + " does not run in CI");
  }
  assert.match(readFileSync(new URL("../../scripts/ci/install-browsers.sh", import.meta.url), "utf8"),
    /playwright install --with-deps "\$@"/);
  let cursor = -1;
  for (const step of order) {
    const next = workflow.indexOf(step);
    assert.ok(next > cursor, "missing or out-of-order workflow step " + step);
    cursor = next;
  }
  assert.equal(evaluateLauncherBudget([{ path: "/", kind: "launcher", encodedBytes: LAUNCHER_BUDGET_BYTES }]).ok, true);
  assert.equal(evaluateLauncherBudget([{ path: "/", kind: "launcher", encodedBytes: LAUNCHER_BUDGET_BYTES + 1 }]).ok, false);
});

it("draws controls and states as icons with one accessible tooltip pattern", () => {
  const app = source("crates/maktab-web/src/app.rs");
  const views = source("crates/maktab-web/src/shell_views.rs");
  const shell = app + "\n" + views;
  const icons = source("crates/maktab-web/src/icons.rs");
  // No bare title attributes: every hint is a role="tooltip" element.
  assert.doesNotMatch(shell, /\stitle=/);
  // Each anchor names its tooltip in both data-tip and aria-describedby, and the
  // tooltip with that id is rendered beside it.
  const appAnchors = [...app.matchAll(/data-tip="([a-z-]+)"/g)].map(m => m[1]);
  const viewAnchors = [...views.matchAll(/"data-tip",\s*"([a-z-]+)"/g)].map(m => m[1]);
  const totalAnchors = appAnchors.length + viewAnchors.length;
  assert.ok(totalAnchors >= 15, "expected icon anchors, found " + totalAnchors);
  for (const id of appAnchors) {
    assert.ok(app.includes('aria-describedby="' + id + '"'), id);
    assert.ok(app.includes('tip("' + id + '"'), id);
  }
  for (const id of viewAnchors) {
    assert.ok(views.includes('"aria-describedby", "' + id + '"'), id);
    assert.ok(views.includes('"tip", "' + id + '"'), id);
  }
  // Former text buttons and state text are icons now; primary actions keep labels.
  for (const id of ["btnSaveTop", "btnKeepTop", "btnCloseDoc", "nextFile", "btnStay",
    "btnRecoverySave", "retryDownload", "themeToggle", "langToggle", "modeChip", "tbSaved"]) {
    const inApp = new RegExp('id="' + id + '"[\\s\\S]{0,700}?inner_html=(live\\(move \\|\\| [^\\n]*)?icons::').test(app);
    const inViews = new RegExp('"' + id + '"[\\s\\S]{0,700}?set_inner_html\\(icons::').test(views);
    assert.ok(inApp || inViews, id);
  }
  assert.match(app, /id="btnOpenTop"[\s\S]{0,1200}?strings\.get\(\)\.open_file/);
  // Vector icons only, decorative to assistive technology; only directional icons mirror.
  assert.doesNotMatch(icons, /<text|font-family/);
  assert.equal(icons.match(/icon!\(dir/g)?.length, 1);
  const css = source("crates/maktab-web/style.css");
  assert.match(css, /\.tip\.open \{[^}]*visibility: visible/);
  assert.match(css, /html\[dir="rtl"\] \.icon-dir \{[^}]*scaleX\(-1\)/);
});

it("gives what the launcher takes from its script short names, and changes nothing else", () => {
  const text = (value: string) => [value.length, ...Buffer.from(value)];
  const part = (kind: number, ...bytes: number[]) => [kind, bytes.length, ...bytes];
  const name = "__wbg_now_0123456789abcdef";
  // It takes that function, a function of another name, a table and a memory. It calls the
  // first one at its start.
  const taking = (other: string) => Buffer.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0,
    ...part(1, 1, 0x60, 0, 0),
    ...part(2, 4, ...text("./m.js"), ...text(name), 0, 0, ...text("./m.js"), ...text(other), 0, 0,
      ...text("./m.js"), ...text("table"), 1, 0x70, 1, 1, 2, ...text("./m.js"), ...text("memory"), 2, 0, 1),
    ...part(8, 0),
    ...part(0, ...text("producers"), 1, 2, 3)]);
  const module = taking("other");
  const script = `/** A note. */
    const given = {
        /**
         * @returns {number}
         */
        ${name}: function() {
            state.calls += "/* no note */".length;
        },
    };
return given;
`;
  const [short, made] = shorten(script, module);
  assert.ok(made.length < module.length - 30, `${made.length} of ${module.length}`);
  assert.ok(!short.includes("0123456789abcdef") && !short.includes("@returns"), short);
  const state = { calls: 0 };
  const given = new Function("state", short)(state);
  const table = new WebAssembly.Table({ element: "anyfunc", initial: 1, maximum: 2 });
  const memory = new WebAssembly.Memory({ initial: 1 });
  new WebAssembly.Instance(new WebAssembly.Module(made), { "./m.js": { ...given, other() {}, table, memory } });
  assert.equal(state.calls, "/* no note */".length);

  // Names that do not fit stop the build.
  assert.throws(() => shorten(script.replace(name, "__wbg_now_ffffffffffffffff"), module), /does not take/);
  assert.throws(() => shorten("", module), /Not in the script/);
  assert.throws(() => shorten(script, taking("_0")), /Taken already: _0/);
  // So does a comment with a license, which would be gone without a word.
  for (const note of ["/*! Some library */", "/**\n * @license MIT\n */", "/* Copyright 2026 Somebody */", "// (c) copyright Somebody",
    "// SPDX-License-Identifier: MIT", "/** @preserve Some library */", "/* Licensed under the Apache License */"]) {
    assert.throws(() => shorten(`${note}\n${script}`, module), /A license in the script/, note);
  }
});

it("puts the functions of the launcher in another order, and each is still called where it was", () => {
  const text = (value: string) => [value.length, ...Buffer.from(value)];
  const part = (kind: number, ...bytes: number[]) => [kind, bytes.length, ...bytes];
  // It takes `tell`, which has the number 0. Its own three functions are 1 to 3.
  const module = Buffer.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0,
    ...part(1, 2, 0x60, 0, 0, 0x60, 1, 0x7f, 0),
    ...part(2, 1, ...text("m"), ...text("tell"), 0, 1),
    ...part(3, 3, 0, 1, 0),
    ...part(4, 1, 0x70, 0, 1),
    ...part(6, 1, 0x7f, 0, 0x41, 5, 0x0b),
    ...part(7, 1, ...text("go"), 0, 1),
    // The third one runs at the start, and is the one in the table.
    ...part(8, 3),
    ...part(9, 1, 0, 0x41, 0, 0x0b, 1, 3),
    ...part(10, 3,
      // Gives 7 to the second one, then calls what is in the table.
      ...sized(Buffer.from([0, 0x41, 7, 0x10, 2, 0x41, 0, 0x11, 0, 0, 0x0b])),
      // Tells what it is given.
      ...sized(Buffer.from([0, 0x20, 0, 0x10, 0, 0x0b])),
      // Has a local, and tells 9.
      ...sized(Buffer.from([1, 1, 0x7f, 0x41, 9, 0x10, 0, 0x0b])))]);
  const told = (wasm: Buffer) => {
    const list: number[] = [];
    const { exports } = new WebAssembly.Instance(new WebAssembly.Module(wasm), { m: { tell: (n: number) => list.push(n) } });
    (exports.go as () => void)();
    return list;
  };
  assert.deepEqual(told(module), [9, 7, 9]);
  const seen = new Set<string>();
  for (const order of [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]]) {
    const made = reorder(module, order);
    assert.deepEqual(told(made), [9, 7, 9], String(order));
    seen.add(made.toString("hex"));
  }
  assert.equal(seen.size, 6);
  assert.ok(reorder(module, [0, 1, 2]).equals(module));
  assert.deepEqual(told(sortFunctions(module)), [9, 7, 9]);

  const sample = (section: number[], body = [0, 0x0b]) => Buffer.from([
    0, 97, 115, 109, 1, 0, 0, 0, ...part(1, 1, 0x60, 0, 0), ...part(3, 1, 0),
    ...section, ...part(10, 1, body.length, ...body),
  ]);
  assert.throws(() => reorder(sample(part(13, 1, 0, 0)), [0]), /section 13/);
  assert.throws(() => reorder(sample(part(4, 1, 0x40, 0, 0x70, 0, 1, 0xd0, 0x70, 11)), [0]), /table/);
  assert.throws(() => reorder(sample(part(6, 1, 0x70, 0, 0xd2, 0, 11)), [0]), /global/);
  assert.throws(() => reorder(sample(part(9, 1, 1, 0, 1, 0)), [0]), /table/);
  assert.throws(() => reorder(sample([], [0, 0xfd, 12, ...Array(16).fill(0), 0x1a, 11]), [0]), /instruction/);
  const warnings: string[] = [];
  const small = sample([]);
  assert.equal(sortFunctions(small, (s: string) => warnings.push(s)), small);
  assert.match(warnings.join(" "), /warning.*no gain/i);
  // Of a few variants the one that is the smallest after the sort is taken, wherever it is.
  const longer = sample([], [0, ...Array.from({ length: 20 }, (_, index) => [0x41, index, 0x1a]).flat(), 0x0b]);
  for (const codes of [[longer, small], [small, longer]]) {
    const taken = smallestSorted(codes.map((code, index) => ({ name: String(index), code })), () => {});
    assert.ok(taken.code.equals(small));
    assert.equal(taken.name, String(codes.indexOf(small)));
    assert.equal(taken.size, gzipSync(small, { level: 9 }).length);
  }
  // The sort can turn round which one is smaller. The first one has each of three long functions twice, too far
  // apart for gzip to find that before. The other one has four different ones, which no order makes smaller.
  let state = 1;
  const random = () => (state = Math.imul(state, 1_103_515_245) + 12_345 >>> 0) >>> 24;
  const noise = Array.from({ length: 4 }, () => Buffer.from([0, ...Array.from({ length: 2_800 },
    () => [0x41, 0x80 | random(), 0x80 | random(), 0x7f & random(), 0x1a]).flat(), 0x0b]));
  const of = (list: number[]) => Buffer.concat([Buffer.from([0, 97, 115, 109, 1, 0, 0, 0, ...part(1, 1, 0x60, 0, 0),
    ...part(3, list.length, ...list.map(() => 0)), 10]), sized(Buffer.concat([toLeb(list.length), ...list.map(index => sized(noise[index]))]))]);
  const twice = of([0, 1, 2, 0, 1, 2]), single = of([0, 1, 2, 3]);
  const packed = (code: Buffer) => gzipSync(code, { level: 9 }).length;
  assert.ok(packed(twice) > packed(single));
  for (const codes of [[twice, single], [single, twice]]) {
    const taken = smallestSorted(codes.map(code => ({ name: code === twice ? "twice" : "single", code })), () => {});
    assert.equal(taken.name, "twice");
    assert.ok(taken.size < packed(sortFunctions(single, () => {})) && taken.size < packed(single));
    assert.equal(taken.unsorted, packed(twice));
  }
  // A smaller one that takes something else from the script would not fit it.
  const notes: string[] = [];
  const fits = smallestSorted([{ name: "first", code: module }, { name: "other", code: small }], () => {}, false,
    (note: string) => notes.push(note));
  assert.equal(fits.name, "first");
  assert.deepEqual(told(fits.code), [9, 7, 9]);
  assert.match(notes.join("\n"), /^other: left out/m);
  assert.throws(() => smallestSorted([]), /No module/);
  // What it does not know stops the build.
  assert.throws(() => reorder(module, [0, 1]), /one place/);
  assert.throws(() => reorder(module, [0, 1, 1]), /one place/);
  assert.throws(() => sortFunctions(Buffer.concat([module, Buffer.from(part(0, ...text("name")))])), /names or notes/);
});

it("preserves calls across the one-byte index boundary in the sheet worker sort", () => {
  const section = (id: number, bytes: number[]) => [id, ...sized(Buffer.from(bytes))];
  // The exported function at 128 calls 129, which calls 127. Functions
  // 0 and 129 share a run of instructions so the sorter takes 129 first.
  const bodies = Array.from({ length: 130 }, (_, index) => {
    const code = index === 127 ? [0x41, 40] : [0x10, ...toLeb(index === 128 ? 129 : 127)];
    if (index === 0 || index >= 128) code.push(0x41, 1, 0x6a); // add one
    return [...sized(Buffer.from([0, ...code, 0x0b]))];
  });
  const wasm = Buffer.from([
    0, 97, 115, 109, 1, 0, 0, 0,
    ...section(1, [1, 0x60, 0, 1, 0x7f]),
    ...section(3, [...toLeb(bodies.length), ...bodies.map(() => 0)]),
    ...section(7, [1, 2, 103, 111, 0, ...toLeb(128)]),
    ...section(10, [...toLeb(bodies.length), ...bodies.flat()]),
  ]);
  const order = shortCallOrder(wasm, alikeOrder(wasm));
  assert.ok(order);
  const orders = alikeOrders(wasm, [0.6, 0.5, 0.75]);
  assert.deepEqual(orders[0], alikeOrder(wasm));
  for (const one of orders) {
    const { exports } = new WebAssembly.Instance(new WebAssembly.Module(reorder(wasm, one)));
    assert.equal((exports.go as () => number)(), 42);
  }
  assert.deepEqual(order, [...Array(128).keys(), 129, 128]);
  // Exercise the candidate even if gzip prefers the original for this tiny module.
  const candidate = reorder(wasm, order);
  assert.ok(!candidate.equals(wasm));
  assert.deepEqual(reorder(candidate, order), wasm);
  for (const bytes of [candidate, sortFunctions(wasm, console.warn, true)]) {
    const { exports } = new WebAssembly.Instance(new WebAssembly.Module(bytes));
    assert.equal((exports.go as () => number)(), 42);
  }
});

it("finds SIMD in a module of the release, wherever it is, and only there", t => {
  const part = (kind: number, bytes: number[]) => [kind, ...sized(Buffer.from(bytes))];
  type Parts = { takes?: number[]; global?: number[]; locals?: number[]; code?: number[] };
  // Two functions. The second one is as asked, the first one does nothing.
  const module = ({ takes = [], global = [0x7f, 0, 0x41, 0, 0x0b], locals = [0], code = [] }: Parts) =>
    Buffer.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0,
      ...part(1, [2, 0x60, 0, 0, 0x60, takes.length, ...takes, 0]),
      ...part(3, [2, 0, 1]),
      ...part(4, [1, 0x70, 0, 1]),
      ...part(5, [1, 0, 1]),
      ...part(6, [1, ...global]),
      ...part(10, [2, 2, 0, 0x0b, ...sized(Buffer.from([...locals, ...code, 0x0b]))])]);
  const zero = [0xfd, 0x0c, ...Array<number>(16).fill(0)];

  // All of it is as old as Safari 15, and has the bytes of SIMD as numbers.
  const old = module({
    takes: [0x7f, 0x7e, 0x7d, 0x7c],
    locals: [2, 0xfd, 0x01, 0x7f, 1, 0x7c],
    code: [
      0x43, 0xfd, 0x0c, 0xfd, 0x0c, 0x1a,
      0x44, 0xfd, 0x0c, 0xfd, 0x0c, 0xfd, 0x0c, 0xfd, 0x0c, 0x1a,
      0x41, 0xfd, 0x0c, 0x1a, 0x42, 0xfd, 0xfd, 0x0c, 0x1a,
      // A load with an offset of 253, and memory that is filled and copied.
      0x41, 0, 0x28, 2, 0xfd, 0x01, 0x1a,
      0x41, 0, 0x41, 0, 0x41, 0, 0xfc, 0x0b, 0,
      0x41, 0, 0x41, 0, 0x41, 0, 0xfc, 0x0a, 0, 0,
      // A number made whole, two choices, a way out of two blocks, and a call through the table.
      0x43, 0, 0, 0, 0, 0xfc, 0, 0x1a,
      0x41, 1, 0x41, 2, 0x41, 3, 0x1b, 0x1a,
      0x41, 1, 0x41, 2, 0x41, 3, 0x1c, 1, 0x7f, 0x1a,
      0x02, 0x40, 0x03, 0x40, 0x41, 0, 0x0e, 1, 0, 1, 0x0b, 0x0b,
      0x41, 0, 0x04, 0x7f, 0x41, 1, 0x05, 0x41, 2, 0x0b, 0x1a,
      0x41, 0, 0x11, 0, 0, 0x10, 0, 0x3f, 0, 0x1a, 0x23, 0, 0x1a, 0x20, 0, 0xc0, 0x1a,
    ],
  });
  assert.ok(WebAssembly.validate(old));
  assert.deepEqual(simdIn(old), []);

  const others: Array<[string, Parts, string[]]> = [
    ["an instruction", { code: [...zero, 0x1a] }, ["function 1"]],
    ["one inside two blocks", { code: [0x02, 0x40, 0x03, 0x40, ...zero, 0x1a, 0x0b, 0x0b] }, ["function 1"]],
    ["one after a number that looks like the end", { code: [0x41, 0x0b, 0x1a, ...zero, 0x1a] }, ["function 1"]],
    ["a local", { locals: [2, 1, 0x7f, 1, 0x7b] }, ["function 1"]],
    ["what a block gives", { code: [0x02, 0x7b, ...zero, 0x0b, 0x1a] }, ["function 1"]],
    ["what a function takes", { takes: [0x7f, 0x7b] }, ["type 1"]],
    ["a value that all share", { global: [0x7b, 0, ...zero, 0x0b] }, ["global 0"]],
  ];
  for (const [what, parts, where] of others) {
    const wasm = module(parts);
    assert.ok(WebAssembly.validate(wasm), what);
    assert.deepEqual(simdIn(wasm), where, what);
  }
  // Threads (0xfe) are too new as well. Whatever it cannot read is never let through.
  assert.throws(() => simdIn(module({ code: [0xfe, 3, 0] })), /Unknown instruction fe/);
  assert.throws(() => simdIn(module({ code: [0x0b, 0x01] })), /More in a function/);

  // One such worker among the others stops the build, and so does one that is not there.
  const dir = mkdtempSync(join(tmpdir(), "maktab-simd-"));
  t.after(() => rmSync(dir, { recursive: true }));
  mkdirSync(join(dir, "assets"));
  const put = (name: string, wasm: Buffer) => writeFileSync(join(dir, "assets", name), wasm);
  put("maktab-web_bg.0123456789ab.wasm", old);
  put("maktab-wasm-nosos_bg.0123456789ab.wasm", old);
  assert.throws(() => checkRelease(dir, ["nosos", "rosoom"]), /Not in the release: maktab-wasm-rosoom_bg/);
  put("maktab-wasm-rosoom_bg.0123456789ab.wasm", old);
  checkRelease(dir, ["nosos", "rosoom"]);
  put("maktab-wasm-rosoom_bg.0123456789ab.wasm", module({ code: [...zero, 0x1a] }));
  assert.throws(() => checkRelease(dir, ["nosos", "rosoom"]), /they have SIMD in them:\nmaktab-wasm-rosoom_bg\.0123456789ab\.wasm: function 1$/);
});
