import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import test from "node:test";
import failureTail from "./failure-tail.mjs";

// Exercise Node's actual reporter loading, event ordering and exit code in CI.
function run(t, file, source) {
  const cwd = mkdtempSync(join(tmpdir(), "maktab-reporter-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  mkdirSync(join(cwd, dirname(file)), { recursive: true });
  writeFileSync(join(cwd, file), source);
  const env = { ...process.env };
  delete env.NODE_TEST_CONTEXT;
  const reporter = new URL("./failure-tail.mjs", import.meta.url);
  const result = spawnSync(process.execPath, [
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
      assert.match(result.stdout, new RegExp(`^FAIL ${engine} case #${ordinal} live-panel\\.spec\\.ts:4:\\d+ error at 8:\\d+$`, "m"));
    }
  }
  assert.ok(result.stdout.length < 600);
});

test("a worker exiting before registration still fails the command", t => {
  const result = run(t, "workers/cloud-server/tests/room.test.ts", `
    console.error("CANARY");
    process.exit(7);
  `);
  assert.equal(result.status, 1);
  assert.match(result.stdout, /FAIL case #1 room\.test\.ts:1:1/);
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
  const file = resolve("tests/shared-notes/live-panel.spec.ts");
  const frames = lines => "CANARY\n::error::bad\n" + lines.map(line => "    at " + line).join("\n");
  const own = (line, column) => `async CANARY (file:///CANARY/live-panel.spec.ts:${line}:${column})`;
  const row = async error => (await Array.fromAsync(failureTail([{
    type: "test:fail", data: { file, name: "CANARY", nesting: 1, testNumber: 3, line: 1, column: 2, details: { error } },
  }]))).join("");
  const begin = "FAIL case #3 live-panel.spec.ts:1:2";
  assert.equal(await row({ cause: { name: "TimeoutError", stack: frames(["CANARY (/CANARY/other.ts:9:9)", own(7, 8), own(9, 1)]) } }),
    begin + " timeout at 7:8 9:1\n");
  // What a wait gave up on is in the cause of its own error.
  assert.equal(await row({ cause: { stack: frames([own(5, 5)]), cause: { code: "ERR_ASSERTION", stack: frames([own(6, 6)]) } } }),
    begin + " assert at 5:5 6:6\n");
  assert.equal(await row({ cause: { stack: frames([1, 2, 2, 3, 4, 5, 6].map(line => own(line, 1))) } }),
    begin + " error at 1:1 2:1 3:1 4:1\n");
  // Where the test is declared comes with every error, and is in the row before that.
  assert.equal(await row({ stack: frames([own(1, 2)]), cause: { stack: frames([own(8, 4), own(1, 2)]) } }), begin + " error at 8:4\n");
  for (const error of [undefined, { stack: frames([own(1, 2)]) }, { cause: "CANARY" }, { cause: { stack: 7 } }, { cause: { stack: frames(["CANARY:1:1", own("CANARY", 1)]) } }])
    assert.equal(await row(error), begin + "\n");
  const loop = { stack: "CANARY" };
  loop.cause = loop;
  assert.equal(await row(loop), begin + "\n");
});
