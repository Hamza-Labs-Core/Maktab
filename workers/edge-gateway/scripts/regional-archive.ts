/**
 * One archive for each regional host, from the folder that `stage-release.ts` staged for it:
 *
 *   maktab-web-<host>-<commit>.tar.gz
 *     maktab-web-<host>-<commit>/release.json   where it comes from and the digest of the manifest
 *     maktab-web-<host>-<commit>/web/           the folder for MAKTAB_WEB_DIR
 *
 * The digests go from the archive's `.sha256` file to release.json, to the manifest and from
 * there to every file. It publishes nothing and opens no region.
 */
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { CANONICAL_HOST, type ReleaseManifest } from "../src/index.ts";
import { ENGINES, REGIONAL_HOST } from "./stage-release.ts";

const SLOT = "{{manifest-sha256}}";
const sha = (data: string | Buffer) => createHash("sha256").update(data).digest("hex");

/** The run that staged the files. */
export interface Source {
  readonly repository: string;
  readonly commit: string;
  readonly ref: string;
  readonly event: string;
  readonly run: string;
}

export interface ArchiveRelease {
  readonly schema: 1;
  readonly host: string;
  readonly environment: string;
  readonly region: string;
  readonly release: string;
  readonly manifestSha256: string;
  readonly source: Source;
}

/** The environment and region of a host that can have an archive, and for others why not. */
export function target(host: string): { environment: string; region: string } {
  if (host === CANONICAL_HOST) throw Error("The anonymous preview has no regional archive");
  const other = /^(me|ae)\.maktab(?:\.(?:stage|qa))?\.hamzalabs\.dev$/.exec(host)?.[1];
  if (other === "me") throw Error("me-ksa has no archive: the server refuses the region, because no database in the Kingdom has been checked");
  if (other === "ae") throw Error("ae has no archive: no host is registered for it");
  if (!REGIONAL_HOST.test(host)) throw Error("Unknown host for a regional archive");
  const [region, , environment] = host.split(".");
  return { environment: environment === "hamzalabs" ? "production" : environment, region };
}

function checkSource(source: Source) {
  if (!/^[a-f0-9]{40}$/.test(source.commit) || !/^[\w.-]+\/[\w.-]+$/.test(source.repository) ||
      !/^refs\/\S+$/.test(source.ref) || !/^[a-z_]+$/.test(source.event) || !/^\d+$/.test(source.run))
    throw Error("The archive needs the repository, commit, ref, event and run it comes from");
}

/**
 * Checks a staged folder as the server does (`crates/maktab-server/src/bin/maktab-server/web.rs`),
 * and also that it is a whole editor and has no file that the manifest does not list.
 */
export function checkPack(dir: string, host: string): { release: string; manifestSha256: string } {
  target(host);
  const listed = readFileSync(join(dir, "manifest.json"));
  const manifest: ReleaseManifest = JSON.parse(listed.toString("utf8"));
  if (manifest.schema !== 1 || !manifest.release) throw Error("The manifest is not valid");
  if (manifest.host !== host) throw Error("The folder was staged for another host");
  if (manifest.live !== true) throw Error("The folder was staged without sharing");

  const manifestSha256 = sha(listed);
  const page = readFileSync(join(dir, "index.html"), "utf8");
  if (!page.includes(`name="maktab-manifest-sha256" content="${manifestSha256}"`)) throw Error("The page belongs to another manifest");
  if (sha(page.replace(manifestSha256, SLOT)) !== manifest.pageSha256) throw Error("The page is not the staged one");

  const files = new Set(["index.html", "manifest.json"]);
  for (const [path, entry] of Object.entries(manifest.assets)) {
    if (path === "/" || path === "/manifest.json") continue;
    const short = /^\/assets\/[a-z0-9_-]+\.([a-f0-9]{12})\.[a-z0-9]+$/.exec(path)?.[1];
    if (!short) throw Error("The manifest lists a name that is not served: " + path);
    const found = sha(readFileSync(join(dir, path)));
    if (found !== entry.sha256 || !found.startsWith(short)) throw Error("A file is not the one in the manifest: " + path);
    files.add(path.slice(1));
  }
  for (const entry of readdirSync(dir, { recursive: true, withFileTypes: true })) {
    const path = relative(dir, join(entry.parentPath, entry.name)).replaceAll("\\", "/");
    if (entry.isDirectory() ? path !== "assets" : !entry.isFile() || !files.has(path))
      throw Error("The folder has something that the manifest does not list: " + path);
  }

  const workers = manifest.workers ?? {};
  if (Object.keys(workers).sort().join() !== [...ENGINES].sort().join()) throw Error("The editor does not have all engines");
  if (!manifest.launcher?.length || !manifest.packs?.length) throw Error("The editor has no launcher or no fonts");
  for (const path of [...manifest.launcher, ...Object.values(workers), ...manifest.packs.map(pack => pack.path)])
    if (!files.has(path.slice(1))) throw Error("The editor needs a file that the manifest does not list: " + path);
  return { release: manifest.release, manifestSha256 };
}

/** Writes the archive of `host` and its `.sha256` file to `out`. Needs GNU tar. */
export function packArchive(dir: string, host: string, source: Source, out: string): { file: string; sha256: string } {
  const about: ArchiveRelease = { schema: 1, host, ...target(host), ...checkPack(dir, host), source };
  checkSource(source);
  const name = `maktab-web-${host}-${source.commit.slice(0, 12)}`;
  const work = mkdtempSync(join(tmpdir(), "maktab-archive-"));
  try {
    cpSync(dir, join(work, name, "web"), { recursive: true });
    writeFileSync(join(work, name, "release.json"), JSON.stringify(about, null, 2) + "\n");
    checkArchive(join(work, name), host, source.commit);
    mkdirSync(out, { recursive: true });
    const file = `${name}.tar.gz`;
    // The same files always give the same archive, and every account may read them: the
    // server does not run as the one who unpacks it.
    execFileSync("tar", ["--format=ustar", "--sort=name", "--mtime=@946684800", "--owner=0", "--group=0", "--numeric-owner",
      "--mode=u=rwX,go=rX", "-I", "gzip -n", "-cf", resolve(out, file), "-C", work, name]);
    const sha256 = sha(readFileSync(join(out, file)));
    writeFileSync(join(out, file + ".sha256"), `${sha256}  ${file}\n`);
    return { file, sha256 };
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

/** Checks an unpacked archive against the host and the commit that are wanted. */
export function checkArchive(dir: string, host: string, commit: string): ArchiveRelease {
  if (readdirSync(dir).sort().join() !== "release.json,web") throw Error("The archive has other files than release.json and web");
  const about: ArchiveRelease = JSON.parse(readFileSync(join(dir, "release.json"), "utf8"));
  const wanted = { ...target(host), ...checkPack(join(dir, "web"), host) };
  if (about.schema !== 1 || about.host !== host) throw Error("The archive is for another host");
  for (const [key, value] of Object.entries(wanted))
    if (about[key as keyof typeof wanted] !== value) throw Error("release.json does not describe these files: " + key);
  checkSource(about.source);
  if (about.source.commit !== commit) throw Error("The archive comes from another commit");
  return about;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [, , command, dir, host, last] = process.argv;
  const env = process.env;
  if (command === "pack" && dir && host && last) {
    const { file, sha256 } = packArchive(dir, host, {
      repository: env.GITHUB_REPOSITORY ?? "", commit: env.GITHUB_SHA ?? "", ref: env.GITHUB_REF ?? "",
      event: env.GITHUB_EVENT_NAME ?? "", run: env.GITHUB_RUN_ID ?? "",
    }, last);
    console.log(`${sha256}  ${file}`);
  } else if (command === "check" && dir && host && last) {
    console.log(JSON.stringify(checkArchive(dir, host, last), null, 2));
  } else {
    throw Error("Expected: pack <staged folder> <host> <output folder>, or check <unpacked archive> <host> <commit>");
  }
}
