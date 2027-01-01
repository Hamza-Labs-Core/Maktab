/**
 * Builds the public font packs, each one opaque Brotli container. Base: Carlito Regular,
 * Noto Naskh Arabic and the signs neither has, Nosos Symbols. Weights: Carlito Bold, for
 * diagrams, slides and sheets. The Arabic font is variable, so its bold is in the Base pack
 * already. The layout mirrors `build_container` in
 * `crates/maktab-protocol/src/web/pack.rs`, which the worker parses and verifies.
 *
 * The inputs are the fonts shipped by `nosos-text`, pinned here by SHA-256 so native,
 * mobile and web lay out with the same faces. A pack is public release data: it is
 * named only by its fixed identifier and digest, never by anything from a document.
 */

import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { brotliCompressSync, brotliDecompressSync, constants } from "node:zlib";

export const PACK_SCHEMA = 1;
export const MAX_PACK_COMPRESSED_BYTES = 8 * 1024 * 1024;
export const MAX_PACK_RAW_BYTES = 16 * 1024 * 1024;

/** Wire tags of `FaceFamily`, in declaration order. */
const FAMILY = { Carlito: 1, "Noto Naskh Arabic": 2, "Nosos Symbols": 9 } as const;

export interface FaceInput {
  readonly file: string;
  readonly family: keyof typeof FAMILY;
  readonly weight: number;
  readonly italic: boolean;
  readonly sha256: string;
  readonly license: string;
}

export const BASE_FACES: readonly FaceInput[] = [
  { file: "Carlito-Regular.ttf", family: "Carlito", weight: 400, italic: false,
    sha256: "f6418f708baede9789daef5d458c0f53d2a888af9820e8062934e504fedc6595", license: "Carlito-OFL.txt" },
  { file: "NotoNaskhArabic.ttf", family: "Noto Naskh Arabic", weight: 400, italic: false,
    sha256: "67b5a525a661b607971fbd3f96a81b89d3a768e74534fca84f18ac97e6fab72f", license: "NotoNaskhArabic-OFL.txt" },
  // 399 signs, such as arrows and mathematics, that would show as an empty box.
  { file: "NososSymbols.ttf", family: "Nosos Symbols", weight: 400, italic: false,
    sha256: "980dd9df21ab70dd6f744f73e53d8c1f78f19d37a9feb3ee2fb5bda350332f5e", license: "NososSymbols-OFL.txt" },
];

export const WEIGHTS_FACES: readonly FaceInput[] = [
  { file: "Carlito-Bold.ttf", family: "Carlito", weight: 700, italic: false,
    sha256: "bb5d20f79b82599ec72983597437373a80f2d2085fa91fc144fd74e876a594db", license: "Carlito-OFL.txt" },
];

export interface PackDescriptor {
  readonly id: string;
  readonly schema: number;
  readonly version: number;
  readonly brLen: number;
  readonly rawLen: number;
  readonly brSha256: string;
  readonly rawSha256: string;
}

export interface BuiltPack {
  readonly descriptor: PackDescriptor;
  readonly compressed: Buffer;
  readonly raw: Buffer;
  readonly licenses: string;
}

const sha = (data: Buffer) => createHash("sha256").update(data).digest("hex");

/** `MKFP`, schema, pack, version, face count, 48-byte face records, then the faces. */
export function buildContainer(pack: number, version: number, faces: readonly { input: FaceInput; data: Buffer }[]): Buffer {
  const head = Buffer.alloc(12 + faces.length * 48);
  head.write("MKFP", 0, "latin1");
  head.writeUInt16LE(PACK_SCHEMA, 4);
  head.writeUInt8(pack, 6);
  head.writeUInt32LE(version, 7);
  head.writeUInt8(faces.length, 11);
  let offset = head.length;
  faces.forEach(({ input, data }, index) => {
    const at = 12 + index * 48;
    head.writeUInt8(FAMILY[input.family], at);
    head.writeUInt16LE(input.weight, at + 1);
    head.writeUInt8(input.italic ? 1 : 0, at + 3);
    head.writeUInt32LE(0, at + 4);
    head.writeUInt32LE(offset, at + 8);
    head.writeUInt32LE(data.length, at + 12);
    createHash("sha256").update(data).digest().copy(head, at + 16);
    offset += data.length;
  });
  return Buffer.concat([head, ...faces.map(face => face.data)]);
}

export function sealPack(id: string, wire: number, version: number,
  faces: readonly { input: FaceInput; data: Buffer }[], licenses = ""): BuiltPack {
  const raw = buildContainer(wire, version, faces);
  if (raw.length > MAX_PACK_RAW_BYTES) throw Error("Font pack exceeds its size limit");
  // These bytes ship as-is. Try denser encodings at staging time, keeping the
  // existing quality-9 stream if neither improves it. No font data is subset.
  const encode = (quality: number, mode: number) => brotliCompressSync(raw, { params: {
    [constants.BROTLI_PARAM_QUALITY]: quality,
    [constants.BROTLI_PARAM_MODE]: mode,
    [constants.BROTLI_PARAM_LGWIN]: 22,
    [constants.BROTLI_PARAM_SIZE_HINT]: raw.length,
  } });
  const baseline = encode(9, constants.BROTLI_MODE_GENERIC);
  let compressed = baseline;
  for (const mode of [constants.BROTLI_MODE_GENERIC, constants.BROTLI_MODE_FONT]) {
    const candidate = encode(11, mode);
    if (candidate.length < compressed.length) compressed = candidate;
  }
  if (compressed.length > MAX_PACK_COMPRESSED_BYTES) throw Error("Font pack exceeds its size limit");
  if (!brotliDecompressSync(compressed, { maxOutputLength: raw.length }).equals(raw)) {
    throw Error("Compressed font pack changed the container");
  }
  console.log(id + " Brotli bytes: " + baseline.length + " at quality 9, " + compressed.length + " staged");
  return {
    descriptor: { id, schema: PACK_SCHEMA, version, brLen: compressed.length, rawLen: raw.length,
      brSha256: sha(compressed), rawSha256: sha(raw) },
    compressed, raw, licenses,
  };
}

function buildPack(id: string, wire: number, inputs: readonly FaceInput[], fontsDir: string): BuiltPack {
  let licenses = "";
  const faces = inputs.map(input => {
    const data = readFileSync(join(fontsDir, input.file));
    if (sha(data) !== input.sha256) throw Error("Unexpected font bytes: " + input.file);
    licenses += `==== ${input.family} ====\n${readFileSync(join(fontsDir, input.license), "utf8")}\n`;
    return { input, data };
  });
  return sealPack(id, wire, 1, faces, licenses);
}

/** Build the Base pack from a directory holding the pinned upstream fonts. */
export const buildBasePack = (fontsDir: string) => buildPack("base", 1, BASE_FACES, fontsDir);

/** Build the Weights pack from the same directory. */
export const buildWeightsPack = (fontsDir: string) => buildPack("weights", 2, WEIGHTS_FACES, fontsDir);
