import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { it } from "node:test";
import { checkArchive, checkPack, packArchive, target } from "../scripts/regional-archive.ts";
import { ENGINES } from "../scripts/stage-release.ts";
import { CANONICAL_HOST } from "../src/index.ts";

const sha = (data: string | Buffer) => createHash("sha256").update(data).digest("hex");
const EU = "eu.maktab.qa.hamzalabs.dev";
const US = "us.maktab.qa.hamzalabs.dev";
const SOURCE = { repository: "example/maktab", commit: "a".repeat(40), ref: "refs/heads/main", event: "push", run: "1" };

/** A small folder as `stage-release.ts` writes it. The files have only a name. */
function stage(dir: string, host: string, change: (manifest: any) => void = () => {}) {
  mkdirSync(join(dir, "assets"), { recursive: true });
  const assets: Record<string, object> = {
    "/": { contentType: "text/html; charset=utf-8", immutable: false },
    "/manifest.json": { contentType: "application/json; charset=utf-8", immutable: false },
  };
  const put = (stem: string, ext: string) => {
    const path = `/assets/${stem}.${sha(stem).slice(0, 12)}.${ext}`;
    writeFileSync(join(dir, path), stem);
    assets[path] = { contentType: "text/javascript; charset=utf-8", immutable: true, sha256: sha(stem) };
    return path;
  };
  const page = '<!DOCTYPE html>\n<meta name="maktab-manifest-sha256" content="{{manifest-sha256}}">\n';
  const manifest = {
    schema: 1, release: "test", protocolVersion: 1, host, live: true, pageSha256: sha(page),
    launcher: [put("launcher", "js")], assets,
    workers: Object.fromEntries(ENGINES.map(engine => [engine, put("worker-" + engine, "js")])),
    packs: [{ path: put("pack-base", "bin") }],
  };
  change(manifest);
  const json = JSON.stringify(manifest);
  writeFileSync(join(dir, "manifest.json"), json);
  writeFileSync(join(dir, "index.html"), page.replace("{{manifest-sha256}}", sha(json)));
  return dir;
}

function within(test: (root: string) => void) {
  const root = mkdtempSync(join(tmpdir(), "maktab-"));
  try {
    test(root);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

it("has archives for the hosts of eu and us only", () => {
  assert.deepEqual(target(EU), { environment: "qa", region: "eu" });
  assert.deepEqual(target("us.maktab.stage.hamzalabs.dev"), { environment: "stage", region: "us" });
  assert.deepEqual(target("eu.maktab.hamzalabs.dev"), { environment: "production", region: "eu" });
  assert.throws(() => target(CANONICAL_HOST), /preview/);
  for (const environment of ["", ".stage", ".qa"]) {
    assert.throws(() => target(`me.maktab${environment}.hamzalabs.dev`), /no database in the Kingdom/);
    assert.throws(() => target(`ae.maktab${environment}.hamzalabs.dev`), /no host is registered/);
  }
  for (const host of ["", "maktab.hamzalabs.dev", `blobs.${EU}`, `${EU}.example`, `${EU}\n`])
    assert.throws(() => target(host), /Unknown host/);
});

it("takes only a whole editor that was staged for the host", () => within(root => {
  const good = stage(join(root, "good"), EU);
  assert.equal(checkPack(good, EU).manifestSha256, sha(readFileSync(join(good, "manifest.json"))));
  assert.throws(() => checkPack(good, US), /another host/);

  let count = 0;
  const refused = (why: RegExp, change?: (manifest: any) => void, after?: (dir: string) => void) => {
    const dir = stage(join(root, `bad-${count++}`), EU, change);
    after?.(dir);
    assert.throws(() => checkPack(dir, EU), why);
  };
  refused(/another host/, m => { m.host = CANONICAL_HOST; });
  refused(/without sharing/, m => { delete m.live; });
  refused(/not the staged one/, m => { delete m.pageSha256; });
  refused(/all engines/, m => { delete m.workers.nosos; });
  refused(/no launcher or no fonts/, m => { m.packs = []; });
  refused(/does not list: \/assets\/other/, m => { m.launcher.push("/assets/other.js"); });
  refused(/not served/, m => { m.assets["/assets/../secret"] = {}; });
  refused(/not the staged one/, undefined, dir => writeFileSync(join(dir, "index.html"), "<p>", { flag: "a" }));
  refused(/another manifest/, undefined, dir => writeFileSync(join(dir, "manifest.json"), " ", { flag: "a" }));
  refused(/not the one in the manifest/, undefined, dir => {
    const worker = readdirSync(join(dir, "assets")).find(name => name.startsWith("worker-nosos."))!;
    writeFileSync(join(dir, "assets", worker), "changed");
  });
  // A file of the preview, a second folder and a link are not in the manifest.
  refused(/does not list: _headers/, undefined, dir => writeFileSync(join(dir, "_headers"), ""));
  refused(/does not list: other/, undefined, dir => mkdirSync(join(dir, "other")));
  refused(/does not list: assets\/link/, undefined, dir => symlinkSync("../index.html", join(dir, "assets/link")));
}));

it("packs each host on its own, always the same, and bound to its commit", () => within(root => {
  const out = join(root, "out");
  const eu = packArchive(stage(join(root, "eu"), EU), EU, SOURCE, out);
  const us = packArchive(stage(join(root, "us"), US), US, SOURCE, out);
  const name = `maktab-web-${EU}-${"a".repeat(12)}`;
  assert.equal(eu.file, name + ".tar.gz");
  assert.notEqual(eu.sha256, us.sha256);
  assert.deepEqual(readdirSync(out).sort(), [eu.file, eu.file + ".sha256", us.file, us.file + ".sha256"].sort());
  assert.deepEqual(packArchive(join(root, "eu"), EU, SOURCE, join(root, "again")), eu);
  assert.throws(() => packArchive(join(root, "eu"), US, SOURCE, out), /another host/);
  for (const wrong of [{ commit: "" }, { commit: "main" }, { repository: "" }, { ref: "" }, { event: "" }, { run: "" }])
    assert.throws(() => packArchive(join(root, "eu"), EU, { ...SOURCE, ...wrong }, out), /needs the repository/);

  // The steps of the server's README.
  execFileSync("sha256sum", ["-c", eu.file + ".sha256"], { cwd: out, stdio: "ignore" });
  execFileSync("tar", ["-xzf", eu.file], { cwd: out });
  const dir = join(out, name);
  const about = checkArchive(dir, EU, SOURCE.commit);
  assert.deepEqual(about.source, SOURCE);
  assert.deepEqual([about.environment, about.region, about.release], ["qa", "eu", "test"]);
  assert.throws(() => checkArchive(dir, US, SOURCE.commit), /another host/);
  assert.throws(() => checkArchive(dir, EU, "b".repeat(40)), /another commit/);

  const file = join(dir, "release.json");
  for (const [change, why] of [
    [{ host: US }, /another host/],
    [{ region: "us" }, /describe these files: region/],
    [{ environment: "production" }, /describe these files: environment/],
    [{ manifestSha256: sha("") }, /describe these files: manifestSha256/],
    [{ source: { ...SOURCE, run: "" } }, /needs the repository/],
  ] as const) {
    writeFileSync(file, JSON.stringify({ ...about, ...change }));
    assert.throws(() => checkArchive(dir, EU, SOURCE.commit), why);
  }
  writeFileSync(file, JSON.stringify(about));
  // Another release of the same host has its own manifest.
  rmSync(join(dir, "web"), { recursive: true });
  stage(join(dir, "web"), EU, m => { m.protocolVersion = 2; });
  assert.throws(() => checkArchive(dir, EU, SOURCE.commit), /manifestSha256/);
}));
