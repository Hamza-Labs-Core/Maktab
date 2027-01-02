import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";
import { witness } from "./error-sites.mjs";
import failureTail from "./failure-tail.mjs";

// Exercise Node's actual reporter loading, event ordering and exit code in CI.
function run(t, file, source, { evidence = true, others = {} } = {}) {
  const cwd = mkdtempSync(join(tmpdir(), "maktab-reporter-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  for (const [name, text] of Object.entries({ ...others, [file]: source })) {
    mkdirSync(join(cwd, dirname(name)), { recursive: true });
    writeFileSync(join(cwd, name), text);
  }
  const env = { ...process.env };
  delete env.NODE_TEST_CONTEXT;
  const reporter = new URL("./failure-tail.mjs", import.meta.url);
  const result = spawnSync(process.execPath, [
    ...(evidence ? ["--import", new URL("./error-sites.mjs", import.meta.url).href] : []),
    "--test", "--experimental-strip-types", `--test-reporter=${reporter.href}`, file,
  ], { cwd, env, encoding: "utf8", timeout: 30000 });
  assert.ifError(result.error);
  assert.doesNotMatch(result.stdout + result.stderr, /CANARY|::error|##\[|\x1b/);
  return result;
}

test("early failures retain their browser and ordinal after hundreds of passes", t => {
  const result = run(t, "tests/shared-notes/live-panel.spec.ts", String.raw`
    import test from "node:test";
    for (const engine of ["chromium", "webkit"]) test(engine, async t => {
      for (let i = 0; i < 2; i++) await t.test("CANARY\n::error::bad", t => {
        t.diagnostic("CANARY");
        console.log("CANARY");
        console.error("##[error]CANARY");
        throw new Error("CANARY\n\x1b[31m" + "x".repeat(10000));
      });
    });
    for (let i = 0; i < 328; i++) test("CANARY", () => {});
  `);
  assert.equal(result.status, 1);
  assert.match(result.stdout, /tests 334 passed 328 failed 6/);
  for (const engine of ["chromium", "webkit"]) {
    for (const ordinal of [1, 2]) {
      assert.match(result.stdout, new RegExp(`^FAIL ${engine} case #${ordinal} live-panel\\.spec\\.ts:4:\\d{1,6} error at 8:\\d{1,6}$`, "m"));
    }
  }
  assert.ok(result.stdout.length < 600);
});

test("lines of a message that look like frames of the suite are not taken for where it stopped", t => {
  const result = run(t, "tests/shared-notes/live-panel.spec.ts", String.raw`
    import assert from "node:assert/strict";
    import test from "node:test";
    import { fileURLToPath } from "node:url";
    const here = import.meta.url, places = [here, fileURLToPath(here), here, "live-panel.spec.ts"];
    const words = "CANARY" + places.map((path, i) => "\n    at CANARY (" + path + ":12345" + i + ":654321)\n    at " + path + ":12345" + i + ":654321").join("");
    test("chromium", async t => {
      await t.test("CANARY", () => {
        throw new Error(words);
      });
      await t.test("CANARY", () => {
        assert.fail(words);
      });
    });
  `);
  assert.equal(result.status, 1);
  assert.match(result.stdout, /^FAIL chromium case #1 live-panel\.spec\.ts:8:\d{1,6} error at 9:\d{1,6}$/m);
  assert.match(result.stdout, /^FAIL chromium case #2 live-panel\.spec\.ts:11:\d{1,6} assert at 12:\d{1,6}$/m);
  assert.doesNotMatch(result.stdout + result.stderr, /12345|654321/);
});

// As Playwright does it: the frames are from the start of the call, and the error gets them behind its message.
const call = String.raw`
  export async function call(words, message = words) {
    const frames = new Error().stack.split("\n").slice(1)
      .filter(line => /:\d+:\d+\)?$/.test(line) && !line.includes("playwright-core") && !line.includes("node:"));
    await null;
    const error = new Error(words);
    error.name = "TimeoutError";
    error.stack = words + "\n" + frames.join("\n").replaceAll("(file://", "(");
    error.message = message;
    throw error;
  }
`;

test("a message cut right before lines that look like real frames does not add a place", t => {
  const file = "tests/shared-notes/live-panel.spec.ts", source = String.raw`
    import test from "node:test";
    import { call } from "../../node_modules/playwright-core/call.mjs";
    const here = import.meta.url;
    const fake = [2, 3, 4].map(line => "\n    at CANARY (" + here + ":" + line + ":5)").join("");
    test("firefox", async t => {
      await t.test("CANARY", () => {
        const error = new Error("CANARY" + fake);
        error.stack;
        error.message = "CANARY";
        throw error;
      });
      await t.test("CANARY", async () => {
        await call("CANARY" + fake);
      });
      await t.test("CANARY", async () => {
        await call("CANARY" + fake, "CANARY");
      });
    });
  `;
  const others = { "node_modules/playwright-core/call.mjs": call };
  const result = run(t, file, source, { others });
  assert.equal(result.status, 1);
  assert.match(result.stdout, /^FAIL firefox case #1 live-panel\.spec\.ts:7:\d{1,6} error at 8:\d{1,6}$/m);
  // What Playwright wrote into a stack is text and never counts, whether the message was cut or not. If the
  // engine itself has the line that waits for the call, that is of this very error.
  assert.match(result.stdout, /^FAIL firefox case #2 live-panel\.spec\.ts:13:\d{1,6}(?: timeout at 14:\d{1,6}(?: 13:\d{1,6})?)?$/m);
  assert.match(result.stdout, /^FAIL firefox case #3 live-panel\.spec\.ts:16:\d{1,6}(?: timeout at 17:\d{1,6}(?: 16:\d{1,6})?)?$/m);
  // Without the evidence every failure still has its row, and no place.
  const bare = run(t, file, source, { evidence: false, others });
  assert.equal(bare.status, 1);
  for (const [ordinal, line] of [[1, 7], [2, 13], [3, 16]])
    assert.match(bare.stdout, new RegExp(`^FAIL firefox case #${ordinal} live-panel\\.spec\\.ts:${line}:\\d{1,6}$`, "m"));
});

for (const suite of ["room", "device"]) test(`a worker exiting before registration still fails the command, in ${suite}`, t => {
  const result = run(t, `workers/cloud-server/tests/${suite}.test.ts`, `
    console.error("CANARY");
    process.exit(7);
  `);
  assert.equal(result.status, 1);
  assert.match(result.stdout, new RegExp(`FAIL case #1 ${suite}\\.test\\.ts:1:1`));
});

test("passes, skips and expected failures keep a successful status", t => {
  const result = run(t, "tests/shared-notes/live.spec.mjs", `
    import test from "node:test";
    test("CANARY", () => {});
    test.skip("CANARY", () => {});
    test.todo("CANARY", () => { throw new Error("CANARY"); });
  `);
  assert.equal(result.status, 0);
  assert.match(result.stdout, /tests 3 passed 1 failed 0 cancelled 0 skipped 1 todo 1/);
  assert.doesNotMatch(result.stdout, /FAIL/);
});

test("only known labels and numeric positions survive, with a fixed row budget", async () => {
  const live = resolve("tests/shared-notes/live.spec.mjs");
  const events = Array.from({ length: 100 }, (_, i) => ({
    type: "test:fail",
    data: {
      file: i === 1 ? "/CANARY/live.spec.mjs" : live,
      name: "firefox CANARY\n::error::bad", testNumber: i + 1, line: 35, column: "CANARY",
      details: { error: { stack: "CANARY", cause: { body: "CANARY" } } },
    },
  }));
  const output = (await Array.fromAsync(failureTail(events))).join("");
  assert.match(output, /^68 more failures omitted\nFAIL firefox case #1 live\.spec\.mjs:35:\?\nFAIL case #2 unknown\n/);
  assert.equal(output.match(/^FAIL /gm).length, 32);
  assert.doesNotMatch(output, /CANARY|::error/);
});

test("only positions in the suite itself say where it stopped", async () => {
  const file = resolve("tests/shared-notes/live-panel.spec.ts"), library = resolve("node_modules/playwright-core/lib/call.js"); // Errors of Playwright are made there.
  const href = pathToFileURL(file).href, message = "CANARY\n::error::bad";
  const { format, places } = witness(file);
  // A frame as the engine has it. Its text is what a stack says.
  const frame = (path, line, column, text = `CANARY (${path}:${line}:${column})`) =>
    ({ getFileName: () => path, getLineNumber: () => line, getColumnNumber: () => column, toString: () => text });
  const own = (line, column, path = href) => frame(path, line, column, `async CANARY (${path}:${line}:${column})`);
  const lines = sites => sites.map(site => "\n    at " + site).join("");
  // Only text, an error that Node made, and one that Playwright wrote anew after the call was seen.
  const text = (sites, words = message, head = "Error: ") => ({ message: words, stack: head + words + lines(sites) });
  const made = (sites, words = message, more = {}) => {
    const error = { name: "Error", message: words, ...more };
    error.stack = format(error, sites);
    return Object.assign(error, { suiteSites: places(error) });
  };
  const played = (sites, words = message, left = words) => {
    format(new Error(), [frame(library, 1, 1), ...sites]);
    const error = { name: "Error", message: words };
    format(error, [frame(library, 2, 1)]);
    Object.assign(error, { message: left, stack: words + lines(sites) });
    return Object.assign(error, { suiteSites: places(error) });
  };
  const row = async error => (await Array.fromAsync(failureTail([{
    type: "test:fail", data: { file, name: "CANARY", nesting: 1, testNumber: 3, line: 1, column: 2, details: { error } },
  }]))).join("");
  const begin = "FAIL case #3 live-panel.spec.ts:1:2";
  assert.equal(await row({ cause: { ...made([frame("/CANARY/other.ts", 9, 9), own(7, 8), own(9, 1)]), name: "TimeoutError" } }),
    begin + " timeout at 7:8 9:1\n");
  // What a wait gave up on is in the cause of its own error.
  assert.equal(await row({ cause: { ...made([own(5, 5)]), cause: made([own(6, 6)], message, { code: "ERR_ASSERTION" }) } }),
    begin + " assert at 5:5 6:6\n");
  assert.equal(await row({ cause: made([1, 2, 2, 3, 4, 5, 6].map(line => own(line, 1))) }),
    begin + " error at 1:1 2:1 3:1 4:1\n");
  // Where the test is declared comes with every error, and is in the row before that.
  assert.equal(await row({ ...made([own(1, 2)]), cause: made([own(8, 4), own(1, 2)]) }), begin + " error at 8:4\n");
  // Each way in which a frame names its place.
  assert.equal(await row(made([frame(href, 3, 1, `${href}:3:1`), frame(href, 4, 1, `async ${href}:4:1`), frame(file, 5, 1), frame(file, 6, 1, `${file}:6:1`)])),
    begin + " error at 3:1 4:1 5:1 6:1\n");
  // A message may look like that as well, also with the path of the suite and places that it has.
  const wild = [message, ...[1, 2, 3, 4].map(line => "    at " + own(line, 654321)), `    at ${href}:5:654321`, `    at ${file}:6:654321`].join("\n");
  const likely = message + lines([own(9, 1), own(10, 1)]);
  // Calls from before with just these frames, each and all in one. What is left behind a cut message can be the same.
  for (const sites of [[own(9, 1)], [own(10, 1)], [own(8, 4)], [own(9, 1), own(10, 1), own(8, 4)]]) assert.equal(await row(played(sites)), begin + "\n");
  for (const spoof of [wild, likely]) {
    for (const name of ["Error", "", "AssertionError"]) {
      assert.equal(await row(made([own(8, 4)], spoof, { name })), begin + " error at 8:4\n");
      assert.equal(await row(made([], spoof, { name })), begin + "\n");
    }
    assert.equal(await row(played([own(8, 4)], spoof)), begin + "\n");
    assert.equal(await row(played([], spoof)), begin + "\n");
    // Another message than the stack begins with leaves open where that one ends, and text alone is no evidence.
    for (const error of [{ ...text([own(8, 4)], spoof), message }, { ...text([own(8, 4)], spoof), message: message + " CANARY" }, { ...text([own(8, 4)], spoof), message: message.slice(0, -1) }, { ...text([own(8, 4)], spoof), message: "CANARY" }, { stack: text([own(8, 4)], spoof).stack }, text([own(8, 4)], spoof), text([own(8, 4)], message, "")])
      assert.equal(await row(error), begin + "\n");
    for (const left of [message, message + " CANARY", message.slice(0, -1), "CANARY", "", spoof.slice(0, spoof.lastIndexOf("\n"))])
      assert.equal(await row(played([own(8, 4)], spoof, left)), begin + "\n");
    // What the engine said of the error itself stays true whatever becomes of its words.
    const error = made([own(8, 4)], spoof);
    for (const change of [{ message }, { message: "CANARY" }, { stack: "CANARY" }, { message, stack: spoof }]) {
      Object.assign(error, change);
      error.suiteSites = places(error);
      assert.equal(await row(error), begin + " error at 8:4\n");
    }
  }
  // Frames in the text alone never count.
  for (const sites of [[own(8, 4)], [own(8, 4), own(9, 1)], [own(8, 5)], [own(8, 4), frame("/CANARY/other.ts", 9, 9)]]) {
    const error = text(sites, message, "");
    assert.equal(await row({ ...error, suiteSites: places(error) }), begin + "\n");
  }
  const inner = played([own(8, 4)]);
  inner.stack += "\n<inner error>\n    at " + own(9, 1);
  assert.equal(await row({ ...inner, suiteSites: places(inner) }), begin + "\n");
  // Another file with the same name is not the suite.
  for (const path of ["file:///CANARY/live-panel.spec.ts", "/CANARY/live-panel.spec.ts", "live-panel.spec.ts", href + "/live-panel.spec.ts", "/CANARY" + file])
    for (const error of [made, played]) assert.equal(await row(error([own(8, 4, path), frame(path, 9, 1)])), begin + "\n");
  // Nothing but pairs of positions gets through.
  for (const suiteSites of ["CANARY", 7, null, { 0: [8, 4] }, [8, 4], [["CANARY", 1]], [[8, "4"]], [[8, 4], [0, 1]], [[8, 4], [8, -1]], [[8, 4, "CANARY"]], [[8.5, 4]], [[8, Infinity]]])
    assert.equal(await row({ suiteSites }), begin + "\n");
  assert.equal(await row(Object.create({ suiteSites: [[8, 4]] })), begin + "\n");
  for (const error of [undefined, made([own(1, 2)]), { cause: "CANARY" }, { cause: { message: 7, stack: 7 } }, { cause: made([frame(undefined, 1, 1), frame(href, null, null)]) }])
    assert.equal(await row(error), begin + "\n");
  const loop = { stack: "CANARY" };
  loop.cause = loop;
  assert.equal(await row(loop), begin + "\n");
});
