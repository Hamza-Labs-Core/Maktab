import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { CANONICAL_HOST, type AssetEntry, type PackEntry, type ReleaseManifest } from "../src/index.ts";
import { buildBasePack, buildWeightsPack } from "./build-pack.ts";

const web = fileURLToPath(new URL("../../../crates/maktab-web/", import.meta.url));
const output = fileURLToPath(new URL("../public/", import.meta.url));
const sha = (data: string | Buffer) => createHash("sha256").update(data).digest("hex");

/** Strip comments and insignificant whitespace from authored CSS while preserving strings and selector spaces. */
export function minifyCss(input: string): string {
  let out = "";
  let i = 0;
  let depth = 0;
  let pendingSpace = false;
  const n = input.length;
  const emitSpaceIfNeeded = (next: string) => {
    if (!pendingSpace) return;
    pendingSpace = false;
    const prev = out.at(-1) ?? "";
    if (!prev || !next) return;
    const drop = "{};,>".includes(prev) || "{};,>".includes(next) || (depth > 0 && prev === ":");
    if (!drop) out += " ";
  };
  while (i < n) {
    const c = input[i];
    if (c === '"' || c === "'") {
      emitSpaceIfNeeded(c);
      const q = c;
      out += c;
      i++;
      while (i < n) {
        const ch = input[i++];
        out += ch;
        if (ch === "\\" && i < n) out += input[i++];
        else if (ch === q) break;
      }
    } else if (c === "/" && input[i + 1] === "*") {
      i += 2;
      while (i < n && !(input[i] === "*" && input[i + 1] === "/")) i++;
      i += 2;
      pendingSpace = true;
    } else if (/\s/.test(c)) {
      while (i < n && /\s/.test(input[i])) i++;
      pendingSpace = true;
    } else {
      if (c === "}") {
        pendingSpace = false;
        if (out.endsWith(";")) out = out.slice(0, -1);
        depth = Math.max(0, depth - 1);
      } else {
        emitSpaceIfNeeded(c);
        if (c === "{") depth++;
      }
      out += c;
      i++;
    }
  }
  return out.trim();
}

// What the two subsets of the panel's fonts have, so that one is not fetched for the other's text.
const LATIN = "U+0-FF,U+131,U+152-153,U+2BB-2BC,U+2C6,U+2DA,U+2DC,U+2000-206F,U+20AC,U+2122,U+2191,U+2193,U+2212,U+2215,U+FEFF,U+FFFD";
const ARABIC = "U+600-6FF,U+750-77F,U+870-88E,U+890-891,U+898-8E1,U+8E3-8FF,U+200C-200E,U+2010-2011,U+204F,U+2E41,U+FB50-FDFF,U+FE70-FEFC";

export const ENGINES = ["nosos", "wathaeq", "jadawel", "rosoom", "shara2e7"] as const;

/** One of our own small modules without the lines that are only a note to who reads the source. */
const withoutNotes = (source: string) => source.replace(/^[ \t]*\/\/.*\r?\n/gm, "");

/** Lazy document runtime: per-engine wasm-bindgen output and the pinned upstream fonts. */
export interface EngineInputs {
  readonly workers: string;
  readonly fonts: string;
}

/** The hosts of `AuthEnvironment::regional_host` where a regional server can run. */
export const REGIONAL_HOST = /^(?:eu|us)\.maktab(?:\.(?:stage|qa))?\.hamzalabs\.dev$/;

/**
 * A release is for one host, which the server that holds it compares with its own. Without
 * `MAKTAB_HOST` that is the anonymous preview. A regional host gets the same application with
 * sharing, for the pages reach the API at their own origin.
 */
export function stageRelease(build: string, dir = output, engines?: EngineInputs, live = process.env.MAKTAB_LIVE === "1",
  host = process.env.MAKTAB_HOST || CANONICAL_HOST) {
  const regional = REGIONAL_HOST.test(host);
  if (!regional && host !== CANONICAL_HOST) throw Error("Unknown host for a release");
  if (regional && !live) throw Error("A regional release needs MAKTAB_LIVE=1");
  const manifestPath = join(dir, "manifest.json");
  const assets: Record<string, AssetEntry> = {
    "/": { contentType: "text/html; charset=utf-8", immutable: false },
    "/manifest.json": { contentType: "application/json; charset=utf-8", immutable: false },
  };
  mkdirSync(join(dir, "assets"), { recursive: true });
  // Keep earlier content-addressed objects reachable for open tabs and rollback.
  if (existsSync(manifestPath)) {
    const previous: ReleaseManifest = JSON.parse(readFileSync(manifestPath, "utf8"));
    // Files of one host must not be published on another one.
    if (previous.host !== host) throw Error("The folder holds a release for another host");
    for (const [path, entry] of Object.entries(previous.assets)) {
      if (/^\/assets\/[a-z0-9_-]+\.[a-f0-9]{12}\.[a-z0-9]+$/.test(path) &&
          entry.sha256 && existsSync(join(dir, path)) && sha(readFileSync(join(dir, path))) === entry.sha256) {
        assets[path] = entry;
      }
    }
  }
  const launcher: string[] = [];
  // Content-addressed, immutable and listed in the manifest, but fetched only when a
  // document needs it. Nothing emitted here is part of the cold launcher.
  function emitLazy(stem: string, ext: string, contentType: string, data: Buffer | string) {
    const digest = sha(data);
    const path = `/assets/${stem}.${digest.slice(0, 12)}.${ext}`;
    writeFileSync(join(dir, path), data);
    assets[path] = { contentType, immutable: true, sha256: digest };
    return path;
  }
  function emit(stem: string, ext: string, contentType: string, data: Buffer | string) {
    const path = emitLazy(stem, ext, contentType, data);
    launcher.push(path);
    return path;
  }

  // Alexandria v5.100 (SIL OFL 1.1, Arabic + Latin, variable wght 100-900),
  // the Hamza Labs UI typeface, converted losslessly from the upstream TTF.
  const fonts = [
    // Restrict the variable axis to the UI weights, retaining the full character map.
    // fontTools.varLib.instancer with wght=400:700 on the original Alexandria WOFF2.
    ["alexandria", "Alexandria", "ui-ar-en", "400 700"],
  ];
  /** Emit a font with its license, and give the style that names both. */
  function face(file: string, family: string, stem: string, weights: string, put: typeof emitLazy, range?: string) {
    const font = readFileSync(join(web, "fonts", file + ".woff2"));
    if (font.subarray(0, 4).toString() !== "wOF2") throw Error("Invalid UI font");
    const path = put(stem, "woff2", "font/woff2", font);
    // The license goes with the font as a text file, which it allows, and the style says where.
    const license = readFileSync(join(web, "fonts", file + "-OFL.txt"), "utf8");
    const notice = license.match(/^Copyright .*$/m)?.[0];
    if (!notice || notice.includes("*/")) throw Error("No copyright notice for " + family);
    const terms = emitLazy(file + "-license", "txt", "text/plain; charset=utf-8", license);
    return `/* ${family}: ${notice} SIL Open Font License 1.1, ${terms} */\n` +
      `@font-face{font-family:'${family}';font-weight:${weights};font-display:swap;src:url('${path}') format('woff2')${range ? ";unicode-range:" + range : ""}}\n`;
  }
  const css = fonts.map(([file, family, stem, weights]) => face(file, family, stem, weights, emit)).join("");
  const style = emit("style", "css", "text/css; charset=utf-8", css + minifyCss(readFileSync(join(web, "style.css"), "utf8")));
  const wasm = readFileSync(join(build, "maktab-web_bg.wasm"));
  if (!WebAssembly.validate(wasm)) throw Error("Invalid launcher WASM");
  const binary = emit("maktab-web_bg", "wasm", "application/wasm", wasm);
  // The tab icon. Its own dark tile keeps it readable on light and dark tabs.
  const icon = emit("icon", "svg", "image/svg+xml", readFileSync(new URL("../../../assets/logo-small.svg", import.meta.url)));
  const jsType = "text/javascript; charset=utf-8";
  const glue = readFileSync(join(build, "maktab-web.js"), "utf8")
    .replaceAll("maktab-web_bg.wasm", binary);
  const module = emit("maktab-web", "js", jsType, glue);
  const recovery = emitLazy("recovery", "js", jsType, readFileSync(join(web, "js/recovery.mjs"), "utf8"));
  let liveBoot = "";
  if (live) {
    const placed: Record<string, string> = {};
    // Each module names the pinned path of every module it uses, so it comes after them.
    const module = (name: string, source: string, stem = name.replace(".mjs", "")) => {
      const pinned = source.replace(/((?:\bfrom|\bimport)\s*)(["'])(\.\/[^"']+)\2/g, (_, before, quote, from) => {
        const path = placed[from.split("/").at(-1)!];
        if (!path) throw Error("Unpinned shared document import: " + from);
        return before + quote + path + quote;
      });
      return placed[name] = emitLazy(stem, "js", jsType, pinned);
    };
    // The document library is big. Only somebody who edits a shared document gets it.
    const loro = join(fileURLToPath(new URL("../../cloud-server/node_modules/loro-crdt/", import.meta.url)), "web");
    const version = JSON.parse(readFileSync(join(loro, "../package.json"), "utf8")).version;
    const locked = JSON.parse(readFileSync(new URL("../../cloud-server/package-lock.json", import.meta.url), "utf8")).packages["node_modules/loro-crdt"].version;
    if (version !== locked) throw Error("The document library is not the one the server uses");
    const code = readFileSync(join(loro, "loro_wasm_bg.wasm"));
    if (!WebAssembly.validate(code)) throw Error("Invalid document library");
    const library = emitLazy("live-loro", "wasm", "application/wasm", code);
    emitLazy("live-loro-license", "txt", "text/plain; charset=utf-8", readFileSync(join(loro, "../LICENSE"), "utf8"));
    const [snippets] = readdirSync(join(loro, "snippets"));
    for (const name of readdirSync(join(loro, "snippets", snippets))) module(name, readFileSync(join(loro, "snippets", snippets, name), "utf8"), "live-loro-" + name.replace(".js", ""));
    // Its glue would look for the WASM beside itself. The panel hands it the pinned path.
    module("loro_wasm.js", readFileSync(join(loro, "loro_wasm.js"), "utf8").replaceAll("loro_wasm_bg.wasm", library), "live-loro-glue");
    const loroPath = module("loro.js", readFileSync(join(loro, "index.js"), "utf8").replace(/^\/\/# sourceMappingURL=.*$/m, ""), "live-loro");
    for (const name of ["live-wire", "live-document", "live-engine", "live-files", "live-journal", "live-session", "live-view",
      "live-tools", "live-audit", "live-access", "live-company", "live-conflicts", "live-history", "live-mentions"])
      module(name + ".mjs", readFileSync(join(web, "js", name + ".mjs"), "utf8"));
    const panel = module("live", readFileSync(join(web, "js/live.mjs"), "utf8"), "live-panel");
    // The faces of the panel's tools. A browser fetches one when there is something to write with it.
    const faces = [["inter", "Inter", "400 700", LATIN], ["arimo", "Arimo", "400 700", LATIN], ["noto-sans-arabic", "Noto Sans Arabic", "400 700", ARABIC]]
      .map(([file, family, weights, range]) => face(file, family, "live-" + file, weights, emitLazy, range)).join("");
    const style = emitLazy("live-panel", "css", "text/css; charset=utf-8", faces + minifyCss(readFileSync(join(web, "js/live.css"), "utf8")));
    liveBoot = `const share=document.createElement("button");
share.type="button";share.className="btn";share.id="liveShare";
share.textContent=document.documentElement.lang==="ar"?"مشاركة":"Share";
document.querySelector(".toolbar-row")?.append(share);
async function openLive(){
  share.disabled=true;
  try {
    const panel=await import("${panel}");
    const link=document.createElement("link");
    link.rel="stylesheet";link.href="${style}";document.head.append(link);
    panel.mount({loro:"${loroPath}",wasm:"${library}",recovery:"${recovery}"},share);
  } finally { share.disabled=false; }
}
share.onclick=openLive;
if(location.hash.startsWith("#s/")||location.hash.startsWith("#live/")) await openLive();`;
  }
  // The manifest is verified against the HTML pin as it is read. The shell takes worker
  // and font pack paths only from this text.
  const boot = emit("launcher", "js", jsType, `import init from "${module}";
const hex = document.querySelector('meta[name="maktab-manifest-sha256"]').content;
const digest = btoa(String.fromCharCode(...hex.match(/../g).map(pair => parseInt(pair, 16))));
const response = await fetch("/manifest.json", { integrity: "sha256-" + digest, credentials: "omit" });
if (!response.ok) throw Error("Release unavailable");
globalThis.maktabManifest = Object.freeze({ json: await response.text(), sha256: hex });
globalThis.maktabRecover = async file => (await import("${recovery}")).recover(file);
await init({ module_or_path: "${binary}" });
${liveBoot}
`);
  const workers: Record<string, string> = {};
  const packs: PackEntry[] = [];
  if (engines) {
    const sources = fileURLToPath(new URL("../../../crates/maktab-wasm/js/", import.meta.url));
    const bootstrap = emitLazy("worker-boot", "js", jsType, withoutNotes(readFileSync(join(sources, "bootstrap.mjs"), "utf8")));
    for (const engine of ENGINES) {
      const name = "maktab-wasm-" + engine;
      const code = readFileSync(join(engines.workers, name + "_bg.wasm"));
      if (!WebAssembly.validate(code)) throw Error("Invalid worker WASM: " + engine);
      const wasmPath = emitLazy(name + "_bg", "wasm", "application/wasm", code);
      const bindings = readFileSync(join(engines.workers, name + ".js"), "utf8");
      if (/\bfrom\s*["']\.|\bimport\s*\(/.test(bindings)) throw Error("Worker glue must be self-contained: " + engine);
      const gluePath = emitLazy(name, "js", jsType, bindings.replaceAll(name + "_bg.wasm", wasmPath));
      // Each entry module names exactly its own three pinned assets.
      const entry = withoutNotes(readFileSync(join(sources, engine + ".mjs"), "utf8"))
        .replace('"./bootstrap.mjs"', JSON.stringify(bootstrap))
        .replace(`"./${name}.js"`, JSON.stringify(gluePath))
        .replace(`"./${name}_bg.wasm"`, JSON.stringify(wasmPath))
        // The bootstrap fetches the WASM under this full digest, the one the manifest lists.
        .replace('"sha256-WASM_DIGEST"', JSON.stringify("sha256-" + Buffer.from(assets[wasmPath].sha256!, "hex").toString("base64")));
      if (entry.includes('"./')) throw Error("Unpinned worker import: " + engine);
      if (entry.includes("WASM_DIGEST")) throw Error("Unpinned worker WASM digest: " + engine);
      workers[engine] = emitLazy("worker-" + engine, "js", jsType, entry);
    }
    for (const pack of [buildBasePack(engines.fonts), buildWeightsPack(engines.fonts)]) {
      const { id, brSha256 } = pack.descriptor;
      const path = emitLazy("pack-" + id, "bin", "application/octet-stream", pack.compressed);
      if (!path.includes(brSha256.slice(0, 12))) throw Error("Pack path must carry its digest");
      emitLazy(`pack-${id}-licenses`, "txt", "text/plain; charset=utf-8", pack.licenses);
      packs.push({ ...pack.descriptor, path });
    }
  }
  const html = readFileSync(join(web, "index.html"), "utf8");
  const release = html.match(/name="maktab-release" content="([^"]+)"/)?.[1];
  if (!release || !html.includes("{{manifest-sha256}}")) throw Error("Missing release metadata");
  // Nothing compresses the page on the way, so the space at the start of its lines stays here.
  const page = html.replace(/^[ \t]+/gm, "").replace("/assets/icon.svg", icon).replace("/assets/style.css", style).replace("/assets/launcher.js", boot);
  // The page names the manifest, so the manifest can name the page only as it is before that.
  const manifest = { schema: 1, release, protocolVersion: 1, host, ...live && { live, pageSha256: sha(page) }, launcher, assets, workers, packs };
  const json = JSON.stringify(manifest) + "\n";
  writeFileSync(manifestPath, json);
  writeFileSync(join(dir, "index.html"), page.replace("{{manifest-sha256}}", sha(json)));
  return manifest;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  if (!process.argv[2]) throw Error("Expected wasm-bindgen output directory");
  const [, , build, dir, workers, fonts] = process.argv;
  if (Boolean(workers) !== Boolean(fonts)) throw Error("Expected both worker output and font directories");
  stageRelease(build, dir, workers && fonts ? { workers, fonts } : undefined);
}
