import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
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

export const ENGINES = ["nosos", "wathaeq", "jadawel", "rosoom", "shara2e7"] as const;

/** Lazy document runtime: per-engine wasm-bindgen output and the pinned upstream fonts. */
export interface EngineInputs {
  readonly workers: string;
  readonly fonts: string;
}

/**
 * The script of wasm-split-cli, which loads the parts of the launcher, inside the script of the
 * launcher. The two name each other, so as two files neither could have its content in its
 * name. Every part is fetched under its full digest.
 */
export function inlineParts(glue: string, loader: string, emitPart: (stem: string) => { path: string; sha256: string }) {
  const names: string[] = [];
  const once = (text: string, pattern: RegExp, by: string) => {
    if (text.match(new RegExp(pattern, pattern.flags + "g"))?.length !== 1) throw Error("Expected once: " + pattern);
    return text.replace(pattern, () => by);
  };
  const body = once(loader, /^import \{ initSync \} from "\.\/maktab-web\.js";\n/m, "")
    .replace(/fetch\(new URL\("\.\/([a-z0-9_]+)\.wasm", import\.meta\.url\)\)/g, (_, stem: string) => {
      const { path, sha256 } = emitPart(stem);
      return `fetch(${JSON.stringify(path)}, { integrity: "sha256-${Buffer.from(sha256, "hex").toString("base64")}", credentials: "omit" })`;
    })
    .replace(/^export const (\w+) =/gm, (_, name: string) => {
      names.push(name);
      return `const ${name} =`;
    });
  if (!names.length || /\bimport\b|^export\b|\.wasm", import/m.test(body)) throw Error("Unexpected loader of the parts");
  const line = /^import \* as (\w+) from ["']\.\/__wasm_split\.js["'];?$/m;
  const name = line.exec(glue)?.[1];
  return once(glue, line, `const ${name} = (() => {\n${body}\nreturn { ${names.join(", ")} };\n})();`);
}

export function stageRelease(build: string, dir = output, engines?: EngineInputs) {
  const manifestPath = join(dir, "manifest.json");
  const assets: Record<string, AssetEntry> = {
    "/": { contentType: "text/html; charset=utf-8", immutable: false },
    "/manifest.json": { contentType: "application/json; charset=utf-8", immutable: false },
  };
  mkdirSync(join(dir, "assets"), { recursive: true });
  // Keep earlier content-addressed objects reachable for open tabs and rollback.
  if (existsSync(manifestPath)) {
    const previous: ReleaseManifest = JSON.parse(readFileSync(manifestPath, "utf8"));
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
  let css = "";
  for (const [file, family, stem, weights] of fonts) {
    const font = readFileSync(join(web, "fonts", file + ".woff2"));
    if (font.subarray(0, 4).toString() !== "wOF2") throw Error("Invalid UI font");
    const path = emit(stem, "woff2", "font/woff2", font);
    css += `/* ${readFileSync(join(web, "fonts", file + "-OFL.txt"), "utf8")} */\n`;
    css += `@font-face{font-family:'${family}';font-weight:${weights};font-display:swap;src:url('${path}') format('woff2')}\n`;
  }
  const style = emit("style", "css", "text/css; charset=utf-8", css + minifyCss(readFileSync(join(web, "style.css"), "utf8")));
  const wasm = readFileSync(join(build, "maktab-web_bg.wasm"));
  if (!WebAssembly.validate(wasm)) throw Error("Invalid launcher WASM");
  const binary = emit("maktab-web_bg", "wasm", "application/wasm", wasm);
  // The tab icon. Its own dark tile keeps it readable on light and dark tabs.
  const icon = emit("icon", "svg", "image/svg+xml", readFileSync(new URL("../../../assets/logo-small.svg", import.meta.url)));
  const jsType = "text/javascript; charset=utf-8";
  let glue = readFileSync(join(build, "maktab-web.js"), "utf8")
    .replaceAll("maktab-web_bg.wasm", binary);
  if (existsSync(join(build, "__wasm_split.js"))) {
    glue = inlineParts(glue, readFileSync(join(build, "__wasm_split.js"), "utf8"), stem => {
      const part = readFileSync(join(build, stem + ".wasm"));
      if (!WebAssembly.validate(part)) throw Error("Invalid part of the launcher: " + stem);
      const path = emitLazy("maktab-web-" + stem, "wasm", "application/wasm", part);
      return { path, sha256: assets[path].sha256! };
    });
  }
  const module = emit("maktab-web", "js", jsType, glue);
  const boot = emit("launcher", "js", jsType, `import init from "${module}";
const hex = document.querySelector('meta[name="maktab-manifest-sha256"]').content;
const digest = btoa(String.fromCharCode(...hex.match(/../g).map(pair => parseInt(pair, 16))));
const response = await fetch("/manifest.json", { integrity: "sha256-" + digest, credentials: "omit" });
if (!response.ok) throw Error("Release unavailable");
// The body is verified against the HTML pin as it is read. The shell takes worker
// and font pack paths only from this text.
globalThis.maktabManifest = Object.freeze({ json: await response.text(), sha256: hex });
await init({ module_or_path: "${binary}" });
`);
  const workers: Record<string, string> = {};
  const packs: PackEntry[] = [];
  if (engines) {
    const sources = fileURLToPath(new URL("../../../crates/maktab-wasm/js/", import.meta.url));
    const bootstrap = emitLazy("worker-boot", "js", jsType, readFileSync(join(sources, "bootstrap.mjs"), "utf8"));
    for (const engine of ENGINES) {
      const name = "maktab-wasm-" + engine;
      const code = readFileSync(join(engines.workers, name + "_bg.wasm"));
      if (!WebAssembly.validate(code)) throw Error("Invalid worker WASM: " + engine);
      const wasmPath = emitLazy(name + "_bg", "wasm", "application/wasm", code);
      const bindings = readFileSync(join(engines.workers, name + ".js"), "utf8");
      if (/\bfrom\s*["']\.|\bimport\s*\(/.test(bindings)) throw Error("Worker glue must be self-contained: " + engine);
      const gluePath = emitLazy(name, "js", jsType, bindings.replaceAll(name + "_bg.wasm", wasmPath));
      // Each entry module names exactly its own three pinned assets.
      const entry = readFileSync(join(sources, engine + ".mjs"), "utf8")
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
  const manifest = { schema: 1, release, protocolVersion: 1, host: CANONICAL_HOST, launcher, assets, workers, packs };
  const json = JSON.stringify(manifest, null, 2) + "\n";
  writeFileSync(manifestPath, json);
  writeFileSync(join(dir, "index.html"), html.replace("{{manifest-sha256}}", sha(json))
    .replace("/assets/icon.svg", icon).replace("/assets/style.css", style).replace("/assets/launcher.js", boot));
  return manifest;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  if (!process.argv[2]) throw Error("Expected wasm-bindgen output directory");
  const [, , build, dir, workers, fonts] = process.argv;
  if (Boolean(workers) !== Boolean(fonts)) throw Error("Expected both worker output and font directories");
  stageRelease(build, dir, workers && fonts ? { workers, fonts } : undefined);
}
