import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import type { AssetEntry, ReleaseManifest } from "../src/index.ts";

const web = fileURLToPath(new URL("../../../crates/maktab-web/", import.meta.url));
const output = fileURLToPath(new URL("../public/", import.meta.url));
const sha = (data: string | Buffer) => createHash("sha256").update(data).digest("hex");

export function stageRelease(build: string, dir = output) {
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
  function emit(stem: string, ext: string, contentType: string, data: Buffer | string) {
    const digest = sha(data);
    const path = `/assets/${stem}.${digest.slice(0, 12)}.${ext}`;
    writeFileSync(join(dir, path), data);
    assets[path] = { contentType, immutable: true, sha256: digest };
    launcher.push(path);
    return path;
  }

  // @fontsource-variable/{noto-naskh-arabic,gelasio}@5.3.1 and inter@5.3.2,
  // normal wght subsets with their original SIL OFL notices.
  const fonts = [
    ["noto-naskh-arabic", "Noto Naskh Arabic", "ui-ar-en", "400 700"],
    ["gelasio", "Gelasio", "gelasio", "400 700"],
    ["inter", "Inter", "inter", "100 900"],
  ];
  let css = "";
  for (const [file, family, stem, weights] of fonts) {
    const font = readFileSync(join(web, "fonts", file + ".woff2"));
    if (font.subarray(0, 4).toString() !== "wOF2") throw Error("Invalid UI font");
    const path = emit(stem, "woff2", "font/woff2", font);
    css += `/* ${readFileSync(join(web, "fonts", file + "-OFL.txt"), "utf8")} */\n`;
    css += `@font-face{font-family:'${family}';font-weight:${weights};font-display:swap;src:url('${path}') format('woff2')}\n`;
  }
  const style = emit("style", "css", "text/css; charset=utf-8", css + readFileSync(join(web, "style.css"), "utf8"));
  const wasm = readFileSync(join(build, "maktab-web_bg.wasm"));
  if (!WebAssembly.validate(wasm)) throw Error("Invalid launcher WASM");
  const binary = emit("maktab-web_bg", "wasm", "application/wasm", wasm);
  const jsType = "text/javascript; charset=utf-8";
  const glue = readFileSync(join(build, "maktab-web.js"), "utf8")
    .replaceAll("maktab-web_bg.wasm", binary);
  const module = emit("maktab-web", "js", jsType, glue);
  const boot = emit("launcher", "js", jsType, `import init from "${module}";
const hex = document.querySelector('meta[name="maktab-manifest-sha256"]').content;
const digest = btoa(String.fromCharCode(...hex.match(/../g).map(pair => parseInt(pair, 16))));
const response = await fetch("/manifest.json", { integrity: "sha256-" + digest, credentials: "omit" });
if (!response.ok) throw Error("Release unavailable");
await response.json();
await init({ module_or_path: "${binary}" });
`);
  const html = readFileSync(join(web, "index.html"), "utf8");
  const release = html.match(/name="maktab-release" content="([^"]+)"/)?.[1];
  if (!release || !html.includes("{{manifest-sha256}}")) throw Error("Missing release metadata");
  const manifest = { schema: 1, release, protocolVersion: 1, host: "maktab.hamzalabs.dev", launcher, assets };
  const json = JSON.stringify(manifest, null, 2) + "\n";
  writeFileSync(manifestPath, json);
  writeFileSync(join(dir, "index.html"), html.replace("{{manifest-sha256}}", sha(json))
    .replace("/assets/style.css", style).replace("/assets/launcher.js", boot));
  return manifest;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  if (!process.argv[2]) throw Error("Expected wasm-bindgen output directory");
  stageRelease(process.argv[2], process.argv[3]);
}
