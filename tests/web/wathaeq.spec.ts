/**
 * S01-04 browser contract: Wathaeq PDF viewer backed by upstream `wathaeq-core` +
 * `wathaeq-render`, Arabic IME search (diacritics + presentation forms + ة/ه),
 * RTL physical axis stability, page jump (`١٢` & `12`), keyboard/pointer organizer,
 * incremental save & reopen, both Bitmap and StraightRgba8 paths, partial/signature
 * (including ObjStm/XRef)/real AES-256 R6 encrypted/P-bit restricted security disclosures,
 * mailto query stripping, 32 MP bounded region tiling, and worker-crash recovery across
 * Chromium, Firefox and WebKit.
 */

import { memoryProbe, workerMemory } from "./jadawel-kit.ts";
import { checkSave } from "./save-matrix.ts";
import { holdWorker, pressStep, stepButtonsNameTheirKeys, watchStepKeys } from "./scene-kit.ts";
import assert from "node:assert/strict";
import { createCipheriv, createHash } from "node:crypto";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { test, type TestContext } from "node:test";
import { deflateSync, gzipSync } from "node:zlib";
import { chromium, firefox, webkit, type Browser, type Page } from "playwright";
import { CANONICAL_HOST, handleRequest } from "../../workers/edge-gateway/src/index.ts";
import {
  COLD_DOCUMENT_BUDGET_BYTES,
  LAUNCHER_BUDGET_BYTES,
  evaluateColdDocumentBudget,
  evaluateLauncherBudget,
  stagedDocument,
  stagedLauncher,
} from "./measure-transfer.ts";
import { neverEmpty, watchFrames } from "./frames.ts";

const dir = "workers/edge-gateway/public";
const manifest = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
const trapSource = readFileSync(new URL("./fixtures/trap.mjs", import.meta.url), "utf8");

interface FlatePageSpec {
  extraDict?: string;
  extraResources?: string;
  content: string;
  inheritMediaBox?: boolean;
}

function utf16beHex(text: string): string {
  const bytes: number[] = [0xfe, 0xff];
  for (let i = 0; i < text.length; i++) {
    const u = text.charCodeAt(i);
    bytes.push((u >> 8) & 0xff, u & 0xff);
  }
  return "<" + Buffer.from(bytes).toString("hex").toUpperCase() + ">";
}

function unicodeTextOps(x: number, y: number, size: number, text: string): string {
  const placeholder = "M".repeat(Math.min(24, Math.max(1, [...text].length)));
  return `/Span << /ActualText ${utf16beHex(text)} >> BDC BT /F1 ${size} Tf ${x} ${y} Td (${placeholder}) Tj ET EMC`;
}

function asciiTextOps(x: number, y: number, size: number, text: string): string {
  const escaped = text.replace(/\\/g, "\\\\").replace(/\(/g, "\\(").replace(/\)/g, "\\)");
  return `BT /F1 ${size} Tf ${x} ${y} Td (${escaped}) Tj ET`;
}

function makeFlatePdf(
  pages: FlatePageSpec[],
  extraObjs: Array<[number, Buffer]> = [],
  extraCatalog = "",
  pagesDictExtra = "",
): Buffer {
  const chunks: Buffer[] = [Buffer.from("%PDF-1.7\n%\xE2\xE3\xCF\xD3\n", "latin1")];
  let offset = chunks[0].length;
  const offsets: Array<[number, number]> = [];
  const push = (buf: Buffer) => {
    chunks.push(buf);
    offset += buf.length;
  };
  const pushStr = (s: string) => push(Buffer.from(s, "latin1"));

  const kids: string[] = [];
  const entries: Array<{ p: number; c: number; spec: FlatePageSpec }> = [];
  let next = 5;
  for (const spec of pages) {
    kids.push(`${next} 0 R`);
    entries.push({ p: next, c: next + 1, spec });
    next += 2;
  }

  offsets.push([1, offset]);
  pushStr(`1 0 obj\n<< /Type /Catalog /Pages 2 0 R ${extraCatalog} >>\nendobj\n`);
  offsets.push([2, offset]);
  pushStr(`2 0 obj\n<< /Type /Pages /Kids [${kids.join(" ")}] /Count ${pages.length} ${pagesDictExtra} >>\nendobj\n`);
  offsets.push([3, offset]);
  pushStr("3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n");
  offsets.push([4, offset]);
  pushStr("4 0 obj\n<< /Producer (Maktab Web Test) >>\nendobj\n");

  for (const e of entries) {
    const media = e.spec.inheritMediaBox ? "" : "/MediaBox [0 0 612 792]";
    offsets.push([e.p, offset]);
    pushStr(
      `${e.p} 0 obj\n<< /Type /Page /Parent 2 0 R ${media} /Resources << /Font << /F1 3 0 R >> ${e.spec.extraResources ?? ""} >> /Contents ${e.c} 0 R ${e.spec.extraDict ?? ""} >>\nendobj\n`,
    );
    const compressed = deflateSync(Buffer.from(e.spec.content, "utf8"));
    offsets.push([e.c, offset]);
    pushStr(`${e.c} 0 obj\n<< /Filter /FlateDecode /Length ${compressed.length} >>\nstream\n`);
    push(compressed);
    pushStr("\nendstream\nendobj\n");
  }

  for (const [num, body] of extraObjs) {
    offsets.push([num, offset]);
    pushStr(`${num} 0 obj\n`);
    push(body);
    pushStr("\nendobj\n");
  }

  offsets.sort((a, b) => a[0] - b[0]);
  const maxObj = (offsets[offsets.length - 1]?.[0] ?? 4) + 1;
  const docId = createHash("sha256").update(Buffer.concat(chunks)).digest().subarray(0, 16).toString("hex").toUpperCase();
  const xrefOff = offset;
  pushStr("xref\n0 1\n0000000000 65535 f \n");
  for (const [n, off] of offsets) {
    pushStr(`${n} 1\n${String(off).padStart(10, "0")} 00000 n \n`);
  }
  pushStr(
    `trailer\n<< /Size ${maxObj} /Root 1 0 R /Info 4 0 R /ID [<${docId}> <${docId}>] >>\nstartxref\n${xrefOff}\n%%EOF\n`,
  );
  return Buffer.concat(chunks);
}

function makeArabicRotated12PagePdf(): Buffer {
  const imageXObj = Buffer.concat([
    Buffer.from(
      "<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length 12 >>\nstream\n",
      "latin1",
    ),
    Buffer.from([0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80, 0x90, 0xa0, 0xb0, 0xc0]),
    Buffer.from("\nendstream", "latin1"),
  ]);
  const extraObjs: Array<[number, Buffer]> = [
    [60, imageXObj],
    [
      61,
      Buffer.from(
        "<< /Type /Annot /Subtype /Link /Rect [20 20 140 42] /A << /S /URI /URI (https://example.org/maktab-review) >> >>",
        "latin1",
      ),
    ],
    [
      62,
      Buffer.from(
        "<< /Type /Annot /Subtype /Link /Rect [20 50 140 72] /A << /S /JavaScript /JS (app.alert(1)) >> >>",
        "latin1",
      ),
    ],
    [
      63,
      Buffer.from(
        "<< /Type /Annot /Subtype /Link /Rect [20 80 140 102] /A << /S /URI /URI (mailto:review@hamzalabs.dev?subject=Review&attach=/etc/passwd&bcc=evil@example.org&body=leak) >> >>",
        "latin1",
      ),
    ],
  ];

  const pages: FlatePageSpec[] = [
    {
      extraDict: "/Rotate 90 /Annots [61 0 R 62 0 R 63 0 R]",
      content: [
        "0.12 0.24 0.48 rg 36 36 180 60 re f",
        unicodeTextOps(60, 680, 16, "هذا الْعَقْد الموقّع و \uFE8D\uFEDF\uFECC\uFED8\uFEAA الثاني"),
      ].join("\n"),
    },
    {
      content: asciiTextOps(60, 680, 14, "Page Two Review"),
    },
    {
      extraResources: "/XObject << /Im0 60 0 R >>",
      content: "q 400 0 0 400 80 120 cm /Im0 Do Q",
    },
  ];
  for (let i = 4; i <= 12; i++) {
    pages.push({
      content: asciiTextOps(60, 680, 14, `Section Page ${i}`),
    });
  }
  return makeFlatePdf(
    pages,
    extraObjs,
    "/PageLabels << /Nums [0 << /S /D /P (A-) /St 1 >>] >>",
  );
}

function makePartialPdf(): Buffer {
  const extraObjs: Array<[number, Buffer]> = [
    [
      60,
      Buffer.from(
        "<< /Type /XObject /Subtype /Image /Width 10000 /Height 10000 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length 4 >>\nstream\n1234\nendstream",
        "latin1",
      ),
    ],
    [
      61,
      Buffer.from(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << /XObject << /Fm0 61 0 R >> >> /Length 8 >>\nstream\n/Fm0 Do \nendstream",
        "latin1",
      ),
    ],
  ];
  return makeFlatePdf(
    [
      {
        extraResources: "/XObject << /Im0 60 0 R >>",
        content: `/Im0 Do\n${asciiTextOps(40, 700, 14, "Partial readable content")}`,
      },
      {
        extraResources: "/XObject << /Fm0 61 0 R >>",
        content: "/Fm0 Do",
      },
    ],
    extraObjs,
  );
}

/** Real PDF 1.7 with Flate-compressed `/Type /ObjStm` + `/Type /XRef` stream carrying `/Type /Sig`. */
function makeSignedObjStmPdf(): Buffer {
  const chunks: Buffer[] = [Buffer.from("%PDF-1.7\n%\xE2\xE3\xCF\xD3\n", "latin1")];
  let offset = chunks[0].length;
  const push = (buf: Buffer) => {
    chunks.push(buf);
    offset += buf.length;
  };
  const pushStr = (s: string) => push(Buffer.from(s, "latin1"));

  const contentCompressed = deflateSync(Buffer.from(asciiTextOps(50, 700, 14, "Signed agreement"), "utf8"));
  const off4 = offset;
  pushStr(`4 0 obj\n<< /Filter /FlateDecode /Length ${contentCompressed.length} >>\nstream\n`);
  push(contentCompressed);
  pushStr("\nendstream\nendobj\n");

  const off5 = offset;
  pushStr("5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n");

  const compressedObjs: Array<[number, string]> = [
    [1, "<< /Type /Catalog /Pages 2 0 R /AcroForm << /SigFlags 3 /Fields [7 0 R] >> >>"],
    [2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>"],
    [3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"],
    [7, "<< /FT /Sig /T (ObjStmSig) /V 8 0 R >>"],
    [8, "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 10 20 30] /Contents <3080> >>"],
  ];
  let header = "";
  let body = "";
  for (const [id, objBody] of compressedObjs) {
    header += `${id} ${body.length} `;
    body += objBody + " ";
  }
  const objStmCompressed = deflateSync(Buffer.from(header + body, "latin1"));
  const off6 = offset;
  pushStr(
    `6 0 obj\n<< /Type /ObjStm /N ${compressedObjs.length} /First ${header.length} /Filter /FlateDecode /Length ${objStmCompressed.length} >>\nstream\n`,
  );
  push(objStmCompressed);
  pushStr("\nendstream\nendobj\n");

  const offXref = offset;
  const rows: Array<[number, number, number]> = [
    [0, 0, 65535],
    [2, 6, 0],
    [2, 6, 1],
    [2, 6, 2],
    [1, off4, 0],
    [1, off5, 0],
    [1, off6, 0],
    [2, 6, 3],
    [2, 6, 4],
    [1, offXref, 0],
  ];
  const xrefPlain = Buffer.alloc(rows.length * 7);
  rows.forEach(([t, f2, f3], idx) => {
    xrefPlain[idx * 7] = t;
    xrefPlain.writeUInt32BE(f2, idx * 7 + 1);
    xrefPlain.writeUInt16BE(f3, idx * 7 + 5);
  });
  const xrefCompressed = deflateSync(xrefPlain);
  const docId = createHash("sha256").update(Buffer.concat(chunks)).digest().subarray(0, 16).toString("hex").toUpperCase();
  pushStr(
    `9 0 obj\n<< /Type /XRef /Size 10 /W [1 4 2] /Root 1 0 R /ID [<${docId}> <${docId}>] /Filter /FlateDecode /Length ${xrefCompressed.length} >>\nstream\n`,
  );
  push(xrefCompressed);
  pushStr(`\nendstream\nendobj\nstartxref\n${offXref}\n%%EOF\n`);
  return Buffer.concat(chunks);
}

function deriveMaterial(seed: string, domain: string): Buffer {
  return createHash("sha256").update(`${domain}:${seed}`).digest();
}

// Deterministic test fixture helper implementing ISO 32000-2 Algorithm 2.B strictly to build
// encrypted PDF fixtures for browser tests (not a user credential store or production secret).
function algorithm2b(inputBytes: Buffer, salt: Buffer, uData: Buffer): Buffer {
  const truncated = inputBytes.subarray(0, 127);
  let k: Buffer = createHash("sha256").update(Buffer.concat([truncated, salt, uData])).digest();
  let round = 0;
  for (;;) {
    round += 1;
    const unit = Buffer.concat([truncated, k, uData]);
    const k1 = Buffer.alloc(unit.length * 64);
    for (let i = 0; i < 64; i++) unit.copy(k1, i * unit.length);
    const cipher = createCipheriv("aes-128-cbc", k.subarray(0, 16), k.subarray(16, 32));
    cipher.setAutoPadding(false);
    const e = Buffer.concat([cipher.update(k1), cipher.final()]);
    let rem = 0;
    for (let i = 0; i < 16; i++) rem = (rem + e[i]) % 3;
    const alg = rem === 0 ? "sha256" : rem === 1 ? "sha384" : "sha512";
    k = createHash(alg).update(e).digest();
    if (round >= 64 && e[e.length - 1] <= round - 32) break;
  }
  return k.subarray(0, 32);
}

/** Real ISO 32000-2 AES-256 R6 (`V=5, R=6, CFM=/AESV3`) encrypted PDF generator. */
function makeAes256R6Pdf(
  pageContent: string,
  userInput: string,
  ownerInput: string,
  permsP: number,
  seed: string,
): Buffer {
  const fileKey = deriveMaterial(seed, "file-key");
  const uSalts = deriveMaterial(seed, "u-salts");
  const oSalts = deriveMaterial(seed, "o-salts");
  const streamIv = deriveMaterial(seed, "stream-iv").subarray(0, 16);
  const permsPad = deriveMaterial(seed, "perms-pad").subarray(0, 4);

  const userBuf = Buffer.from(userInput, "utf8");
  const ownerBuf = Buffer.from(ownerInput, "utf8");
  const uValSalt = uSalts.subarray(0, 8);
  const uKeySalt = uSalts.subarray(8, 16);
  const oValSalt = oSalts.subarray(0, 8);
  const oKeySalt = oSalts.subarray(8, 16);

  const uHash = algorithm2b(userBuf, uValSalt, Buffer.alloc(0));
  const uVal = Buffer.concat([uHash, uValSalt, uKeySalt]);
  const ueKey = algorithm2b(userBuf, uKeySalt, Buffer.alloc(0));
  const ueCipher = createCipheriv("aes-256-cbc", ueKey, Buffer.alloc(16));
  ueCipher.setAutoPadding(false);
  const ueVal = Buffer.concat([ueCipher.update(fileKey), ueCipher.final()]);

  const oHash = algorithm2b(ownerBuf, oValSalt, uVal);
  const oVal = Buffer.concat([oHash, oValSalt, oKeySalt]);
  const oeKey = algorithm2b(ownerBuf, oKeySalt, uVal);
  const oeCipher = createCipheriv("aes-256-cbc", oeKey, Buffer.alloc(16));
  oeCipher.setAutoPadding(false);
  const oeVal = Buffer.concat([oeCipher.update(fileKey), oeCipher.final()]);

  const permsPlain = Buffer.alloc(16);
  permsPlain.writeInt32LE(permsP, 0);
  permsPlain.fill(0xff, 4, 8);
  permsPlain[8] = 0x54; // 'T'
  permsPlain.write("adb", 9, "ascii");
  permsPad.copy(permsPlain, 12);
  const ecb = createCipheriv("aes-256-ecb", fileKey, null);
  ecb.setAutoPadding(false);
  const permsEnc = Buffer.concat([ecb.update(permsPlain), ecb.final()]);

  const flateStream = deflateSync(Buffer.from(pageContent, "utf8"));
  const stmCipher = createCipheriv("aes-256-cbc", fileKey, streamIv);
  const encStream = Buffer.concat([streamIv, stmCipher.update(flateStream), stmCipher.final()]);

  const chunks: Buffer[] = [Buffer.from("%PDF-1.7\n%\xE2\xE3\xCF\xD3\n", "latin1")];
  let offset = chunks[0].length;
  const offsets: number[] = [];
  const push = (buf: Buffer) => {
    chunks.push(buf);
    offset += buf.length;
  };
  const pushStr = (s: string) => push(Buffer.from(s, "latin1"));

  offsets.push(offset);
  pushStr("1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
  offsets.push(offset);
  pushStr("2 0 obj\n<< /Type /Pages /Kids [4 0 R] /Count 1 >>\nendobj\n");
  offsets.push(offset);
  pushStr("3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n");
  offsets.push(offset);
  pushStr("4 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>\nendobj\n");
  offsets.push(offset);
  pushStr(`5 0 obj\n<< /Filter /FlateDecode /Length ${encStream.length} >>\nstream\n`);
  push(encStream);
  pushStr("\nendstream\nendobj\n");
  offsets.push(offset);
  pushStr(
    `6 0 obj\n<< /Filter /Standard /V 5 /R 6 /Length 256 /P ${permsP} /CF << /StdCF << /AuthEvent /DocOpen /CFM /AESV3 /Length 32 >> >> /StmF /StdCF /StrF /StdCF /U <${uVal.toString("hex").toUpperCase()}> /UE <${ueVal.toString("hex").toUpperCase()}> /O <${oVal.toString("hex").toUpperCase()}> /OE <${oeVal.toString("hex").toUpperCase()}> /Perms <${permsEnc.toString("hex").toUpperCase()}> >>\nendobj\n`,
  );

  const docId = deriveMaterial(seed, "doc-id").subarray(0, 16).toString("hex").toUpperCase();
  const xrefOff = offset;
  pushStr("xref\n0 7\n0000000000 65535 f \n");
  for (const off of offsets) {
    pushStr(`${String(off).padStart(10, "0")} 00000 n \n`);
  }
  pushStr(`trailer\n<< /Size 7 /Root 1 0 R /Encrypt 6 0 R /ID [<${docId}> <${docId}>] >>\nstartxref\n${xrefOff}\n%%EOF\n`);
  return Buffer.concat(chunks);
}

function make32MpPdf(): Buffer {
  // 8000 x 4000 = 32,000,000 device pixels at 1x zoom (32 MP).
  return makeFlatePdf([
    {
      extraDict: "/MediaBox [0 0 8000 4000]",
      inheritMediaBox: true,
      content: `0.2 0.45 0.7 rg 80 80 7840 3840 re f\n${asciiTextOps(200, 3600, 32, "32MP Tile Check")}`,
    },
  ]);
}

/** 6-page PDF with solid red page 1 and solid green page 5 for canvas pixel assertions. */
function makeColorPagesPdf(): Buffer {
  const pages: FlatePageSpec[] = [];
  for (let i = 1; i <= 6; i++) {
    const fill =
      i === 1
        ? "0.9 0.1 0.1 rg 0 0 612 792 re f"
        : i === 5
          ? "0.1 0.75 0.2 rg 0 0 612 792 re f"
          : "0.85 0.85 0.85 rg 0 0 612 792 re f";
    pages.push({
      inheritMediaBox: true,
      content: `${fill}\n${asciiTextOps(40, 700, 14, `Color Page ${i}`)}`,
    });
  }
  return makeFlatePdf(pages, [], "", "/MediaBox [0 0 612 792]");
}

/** 600-page PDF exceeding MAX_PDF_SUMMARY_PAGES (512) with blue page 590. */
function make600PagePdf(): Buffer {
  const pages: FlatePageSpec[] = [];
  for (let i = 1; i <= 600; i++) {
    const content =
      i === 590
        ? `0.1 0.25 0.85 rg 0 0 612 792 re f\n${asciiTextOps(40, 700, 14, "Page 590 Body")}`
        : asciiTextOps(40, 700, 14, `Bulk Page ${i}`);
    pages.push({ inheritMediaBox: true, content });
  }
  return makeFlatePdf(pages, [], "", "/MediaBox [0 0 612 792]");
}

/** All pages lose Im0. Each ordinary copy keeps one shared image, the last keeps five. */
function makeTooLargePicturesPdf(pages: number): Buffer {
  const MIB = 1024 * 1024;
  const image = (size: number, data: Buffer) => Buffer.concat([
    Buffer.from(
      `<< /Type /XObject /Subtype /Image /Width ${size} /Height ${size} /ColorSpace /DeviceGray /BitsPerComponent 8 /Length ${data.length} >>\nstream\n`,
      "latin1",
    ),
    data,
    Buffer.from("\nendstream", "latin1"),
  ]);
  const side = 2800;
  const lastSide = 2700;
  const kept = Array.from({ length: 5 }, (_, i) => 902 + i);
  const images: Array<[number, Buffer]> = [
    [900, image(60_000, Buffer.from("1234"))],
    [901, image(side, Buffer.alloc(side * side, 0x55))],
  ];
  for (const id of kept) {
    images.push([id, image(lastSide, Buffer.alloc(lastSide * lastSide, id - 900))]);
  }

  // Every kept stream must be used by the content and small enough to pass
  // preflight on its own. Their raw bytes alone push the last copy over 32 MiB.
  assert.ok(images.every(([, object]) => object.length < 16 * MIB));
  assert.ok((pages - 1) * side * side > 280 * MIB);
  assert.ok(kept.length * lastSide * lastSide > 32 * MIB);
  const page = (ids: number[]): FlatePageSpec => ({
    extraResources: "/XObject << /Im0 900 0 R " + ids.map(id => `/Im${id} ${id} 0 R`).join(" ") + " >>",
    content: "0.9 0.1 0.1 rg 0 0 612 792 re f q 100 0 0 100 0 692 cm /Im0 Do Q " +
      ids.map((id, i) => `q 1 0 0 1 ${300 + i} 300 cm /Im${id} Do Q`).join(" "),
  });
  const pdf = makeFlatePdf([...Array(pages - 1).fill(page([901])), page(kept)], images);
  assert.ok(pdf.length < 64 * MIB);
  return pdf;
}

const arabicRotatedPdf = makeArabicRotated12PagePdf();
const partialPdf = makePartialPdf();
const signedPdf = makeSignedObjStmPdf();
const colorPagesPdf = makeColorPagesPdf();
const sixHundredPagePdf = make600PagePdf();

async function serve(t: TestContext) {
  const state = {
    served: [] as Array<{ path: string; bytes: number }>,
    traps: [] as number[],
    /** Lets `workerMemory` see the memory of the workers that start from now on. */
    memory: false,
  };
  const server = createServer(async (req, res) => {
    const path = req.url!;
    let injected = false;
    const response = await handleRequest(new Request("https://" + CANONICAL_HOST + path, { method: req.method }), {
      ASSETS: {
        async fetch(request) {
          const asset = new URL(request.url).pathname;
          let raw = readFileSync(join(dir, asset));
          if (asset === manifest.workers.wathaeq && state.traps.length) {
            injected = true;
            const after = String(state.traps.shift());
            raw = Buffer.concat([raw, Buffer.from("\n" + trapSource.replace('"__TRAP_AFTER__"', after))]);
          }
          if (asset === manifest.workers.wathaeq && state.memory) {
            injected = true;
            raw = Buffer.concat([Buffer.from(memoryProbe), raw]);
          }
          if (asset.endsWith(".woff2") || asset.endsWith(".bin")) return new Response(raw);
          return new Response(gzipSync(raw, { level: 9 }), { headers: { "content-encoding": "gzip" } });
        },
      },
    });
    const body = Buffer.from(await response.arrayBuffer());
    const headers = Object.fromEntries(response.headers);
    if (injected) headers["cache-control"] = "no-store";
    if (path !== "/favicon.ico") state.served.push({ path, bytes: body.length });
    res.writeHead(response.status, headers);
    res.end(body);
  });
  server.listen(0, "127.0.0.1");
  t.after(() => server.close());
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  return { state, origin: "http://127.0.0.1:" + address.port };
}

async function openApp(browser: Browser, origin: string, forceRgba = false) {
  const context = await browser.newContext({
    locale: "en-US",
    viewport: { width: 1440, height: 1100 },
    reducedMotion: "reduce",
    acceptDownloads: true,
  });
  const page = await context.newPage();
  const log: string[] = [];
  const external: string[] = [];
  const errors: string[] = [];
  page.on("console", msg => log.push(msg.text()));
  page.on("pageerror", err => errors.push(err.message));
  page.on("request", request => {
    if (new URL(request.url()).origin !== origin) external.push(request.url());
  });
  if (forceRgba) {
    await page.addInitScript(() => {
      Object.defineProperty(window, "OffscreenCanvas", { configurable: true, writable: true, value: undefined });
    });
  }
  await page.goto(origin);
  await page.locator("#btnOpenMain").waitFor();
  return { context, page, log, external, errors };
}

async function openPdf(page: Page, name: string, buffer: Buffer) {
  await page.locator("#fileInput").setInputFiles({ name, mimeType: "application/pdf", buffer });
  await page.locator("#wathaeqViewer").waitFor();
}

/** Close the file. An edited one asks first and is discarded; an untouched one never asks. */
async function closeDoc(page: Page, edited = false) {
  await page.locator("#btnCloseDoc").click();
  const prompt = page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"]');
  if (edited) {
    await prompt.waitFor();
    await prompt.locator(".btn-primary").click();
  }
  await page.locator("#btnOpenTop:focus").waitFor();
  assert.equal(await prompt.count(), 0);
}

async function setLang(page: Page, lang: string) {
  if ((await page.evaluate(() => document.documentElement.lang)) !== lang) {
    await page.locator('#langToggle[data-lang="' + lang + '"]').click();
  }
  await page.waitForFunction(l => document.documentElement.lang === l, lang);
}

function assertPdfTelemetryRedacted(log: string[]) {
  const joined = log.join("\n");
  assert.doesNotMatch(
    joined,
    /الْعَقْد|Page Two Review|Partial readable content|Signed agreement|Encrypted body|Owner restricted view|Color Page 5|Page 590 Body|example\.org\/maktab-review|review@hamzalabs\.dev|arabic-rotated\.pdf|partial\.pdf|signed\.pdf|color-pages\.pdf|large-600\.pdf|maktab-pass-42/,
  );
  const telemetry = log.filter(line => line.startsWith("{") && line.includes('"event"'));
  assert.ok(telemetry.length > 0, "expected structured telemetry lines");
  for (const line of telemetry) {
    assert.doesNotMatch(line, /RuntimeError|unreachable|\/assets\/|\.js:\d+/);
    for (const value of Object.values(JSON.parse(line))) {
      assert.ok(typeof value === "number" || (typeof value === "string" && value.length <= 64), line);
    }
  }
}

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  test(name + " zoom and pan project PDF highlights and links into the same tile slice", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page } = await openApp(browser, origin);
    await page.setViewportSize({width:1440, height:900});
    await openPdf(page, "zoom.pdf", makeFlatePdf([{ content: asciiTextOps(90, 460, 18, "Agreement"),
      extraDict: "/Annots [7 0 R]" }], [[7, Buffer.from("<< /Type /Annot /Subtype /Link /Rect [90 390 190 415] /A << /S /URI /URI (https://example.org/) >> >>")]]));
    await page.locator('#wathaeqViewer[data-pdf-pages="1"]:not([data-pdf-tiles="0"])').waitFor();
    await page.locator("#pdfSearchInput").fill("Agreement");
    await page.locator(".pdf-highlight").first().waitFor();
    await page.locator(".pdf-link-safe").first().waitFor();
    const geometry = () => page.evaluate(() => {
      const canvas = document.querySelector("#engineCanvas")!.getBoundingClientRect();
      const y = (selector: string) => document.querySelector(selector)!.getBoundingClientRect().top - canvas.top;
      return { width: canvas.width, mark: y(".pdf-highlight"), link: y(".pdf-link-safe") };
    });
    const initial = await geometry();
    await watchFrames(page, 0);
    await page.locator("#pdfZoomIn").click();
    await page.locator('#engineCanvas[width="765"]').waitFor();
    const zoom = await geometry();
    assert.ok(zoom.width > initial.width * 1.2);
    for (const key of ["mark", "link"] as const)
      assert.ok(Math.abs(zoom[key] / zoom.width - initial[key] / initial.width) < 0.01);
    await page.locator("#pdfZoomIn").click();
    await page.locator("#pdfZoomIn").click();
    await page.locator('#engineCanvas[height="1280"]').waitFor();
    await neverEmpty(page, "the page at another zoom");
    const before = await geometry();
    await page.locator("#pdfViewport").press("ArrowDown");
    const after = await geometry();
    for (const key of ["mark", "link"] as const)
      assert.ok(Math.abs(before[key] - after[key] - 256) < 2, key);
  });

  test(name + " a page that cannot be shown is empty and says so, in place of the page before it", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    // The worker has no such page, however often it is asked: every request for a part of
    // another page than the first gets a page number that does not exist. Previews are left
    // alone. A request ends with whether it is for a preview, and after the envelope (34
    // bytes) come the kinds of request (13: PDF, 4: a part of a page) and the page.
    await page.evaluate(() => {
      const post = Worker.prototype.postMessage;
      let first: string | undefined;
      Worker.prototype.postMessage = function (this: Worker, ...args: any[]) {
        const header = args[0]?.header;
        if (header instanceof ArrayBuffer) {
          const bytes = new Uint8Array(header);
          if (bytes[34] === 13 && bytes[35] === 4 && bytes.at(-1) === 0) {
            const slot = bytes.subarray(36, 52);
            first ??= slot.join();
            // Later only one part of the page is refused, each time it is asked for.
            const kept = window as any;
            const part = bytes.subarray(52).join();
            if (kept.onePart && slot.join() !== first) kept.part ??= part;
            if (slot.join() !== first && (!kept.onePart || kept.part === part)) {
              slot.fill(255);
              (window as any).refused = ((window as any).refused ?? 0) + 1;
            }
          }
        }
        return (post as any).apply(this, args);
      } as typeof post;
    });
    await openPdf(page, "color-pages.pdf", colorPagesPdf);
    await page.locator('#wathaeqViewer[data-pdf-pages="6"]:not([data-pdf-tiles="0"])').waitFor();
    const red = () => page.evaluate(() => {
      const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
      return [...canvas.getContext("2d")!.getImageData(120, 120, 1, 1).data];
    });
    await page.waitForFunction(() =>
      document.querySelector<HTMLCanvasElement>("#engineCanvas")!.getContext("2d")!.getImageData(120, 120, 1, 1).data[0]! > 200);
    const banner = page.locator("#pdfPageFailedBanner");
    assert.equal(await banner.count(), 0);

    await page.locator("#pdfNextPage").click();
    await page.locator('#wathaeqViewer[data-pdf-page="2"]').waitFor();
    await banner.waitFor();
    assert.ok(await page.evaluate(() => (window as any).refused) > 0);
    assert.match(await banner.innerText(), /This page can't be shown here/);
    assert.deepEqual(await red(), [0, 0, 0, 0], "nothing of page 1 is left");
    await setLang(page, "ar");
    assert.match(await banner.innerText(), /تعذّر عرض هذه الصفحة هنا/);

    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="0"] .pdf-page-select').click();
    await page.locator('#wathaeqViewer[data-pdf-page="1"]').waitFor();
    await banner.waitFor({ state: "detached" });
    const [r, , , a] = await red();
    assert.ok(r! > 200 && a! > 200, "page 1 is back");

    // A page of which one part cannot be shown says that, and shows the rest.
    await page.evaluate(() => { (window as any).onePart = true; });
    await page.locator("#pdfNextPage").click();
    await page.locator('#wathaeqViewer[data-pdf-page="2"]').waitFor();
    await banner.waitFor();
    assert.match(await banner.innerText(), /تعذّر عرض أجزاء من هذه الصفحة/);
    await setLang(page, "en");
    assert.match(await banner.innerText(), /Parts of this page can't be shown here/);
    const covered = await page.evaluate(() => {
      const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
      const { data } = canvas.getContext("2d")!.getImageData(0, 0, canvas.width, canvas.height);
      let pixels = 0;
      for (let p = 3; p < data.length; p += 4) pixels += data[p]! > 0 ? 1 : 0;
      return pixels / (canvas.width * canvas.height);
    });
    assert.ok(covered > 0.05 && covered < 0.95, `${covered} of the page is there`);
    assert.deepEqual(errors, []);
  });

  test(name + " Wathaeq viewer: Arabic IME search, RTL axes, page jump, organizer, save/reopen and RGBA fallback", async t => {
    const { state, origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log, external, errors } = await openApp(browser, origin, false);

    // Budget gates hold for launcher and cold Wathaeq viewer.
    const launcherReport = evaluateLauncherBudget(stagedLauncher(dir));
    assert.ok(launcherReport.ok && launcherReport.totalBytes <= LAUNCHER_BUDGET_BYTES, launcherReport.violations.join(", "));
    const wathaeqCold = evaluateColdDocumentBudget([...stagedLauncher(dir), ...stagedDocument(dir, "wathaeq")]);
    assert.ok(wathaeqCold.ok && wathaeqCold.totalBytes <= COLD_DOCUMENT_BUDGET_BYTES, wathaeqCold.violations.join(", "));

    await openPdf(page, "arabic-rotated.pdf", arabicRotatedPdf);
    await page.locator('#wathaeqViewer[data-pdf-pages="12"]:not([data-pdf-tiles="0"])').waitFor();
    const organizer = page.locator("#pdfOrganizer");
    await organizer.locator('[data-page-index="0"] canvas[data-painted]').waitFor();
    const first = organizer.locator('[data-page-index="0"] canvas');
    assert.ok(await first.evaluate((c: HTMLCanvasElement) => {
      const pixels = c.getContext("2d")!.getImageData(0, 0, c.width, c.height);
      return new Set(new Uint32Array(pixels.data.buffer)).size > 1;
    }));
    await organizer.evaluate(el => {
      new MutationObserver(changes => {
        for (const {target} of changes) {
          const canvas = target as HTMLCanvasElement;
          if (!canvas.hasAttribute("data-painted")) continue;
          const rgba = canvas.getContext("2d")!.getImageData(0, 0, canvas.width, canvas.height).data;
          if (!rgba.some(x => x !== 0)) el.setAttribute("data-blank", "true");
        }
      }).observe(el, { attributes: true, subtree: true, attributeFilter: ["data-painted"] });
    });
    const toggle = organizer.locator('[data-page-index="0"] summary');
    await toggle.click();
    await toggle.focus();
    await organizer.evaluate(el => { el.scrollTop = el.scrollHeight; });
    await organizer.locator('[data-page-index="11"] canvas[data-painted]').waitFor();
    assert.ok(await organizer.locator("canvas").count() <= 9);
    assert.ok(await toggle.evaluate(el => el === document.activeElement && el.parentElement!.hasAttribute("open")));
    await toggle.evaluate(el => el.parentElement!.removeAttribute("open"));
    await organizer.evaluate(el => { el.scrollTop = 0; });
    await organizer.locator('[data-page-index="0"] canvas[data-painted]').waitFor();
    assert.equal(await page.locator("#wathaeqViewer").getAttribute("data-pdf-label"), "A-1");
    assert.equal(await page.locator("#wathaeqViewer").getAttribute("data-pdf-rotation"), "90");

    // Arabic IME composition in search box (`الْعَقْد`), then diacritic-free query `العقد`.
    const searchInput = page.locator("#pdfSearchInput");
    await searchInput.focus();
    await searchInput.evaluate(el => {
      el.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
      (el as HTMLInputElement).value = "الْعَقْد";
      el.dispatchEvent(new InputEvent("input", { bubbles: true, isComposing: true }));
      el.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: "الْعَقْد" }));
    });
    await page.locator(".pdf-highlight").first().waitFor();
    const boxWithMarks = await page.locator(".pdf-highlight").first().evaluate(el => ({
      left: el.getAttribute("data-box-left"),
      top: el.getAttribute("data-box-top"),
    }));
    await searchInput.fill("العقد");
    await page.locator(".pdf-highlight").first().waitFor();
    const boxWithoutMarks = await page.locator(".pdf-highlight").first().evaluate(el => ({
      left: el.getAttribute("data-box-left"),
      top: el.getAttribute("data-box-top"),
    }));
    // Diacritic-free search maps back to the exact original rotated glyph boxes.
    assert.deepEqual(boxWithoutMarks, boxWithMarks);

    // Safe external links require explicit confirmation (and mailto strips attach/bcc/body); blocked link is inert.
    assert.equal(await page.locator(".pdf-link-blocked").getAttribute("aria-disabled"), "true");
    await page.locator(".pdf-link-safe").first().click();
    await page.locator("#pdfLinkConfirmDialog").waitFor();
    assert.equal(await page.locator("#pdfLinkConfirmTarget").innerText(), "https://example.org/maktab-review");
    await page.locator("#pdfLinkConfirmCancel").click();
    await page.locator("#pdfLinkConfirmDialog").waitFor({ state: "detached" });

    await page.locator(".pdf-link-safe").nth(1).click();
    await page.locator("#pdfLinkConfirmDialog").waitFor();
    assert.equal(await page.locator("#pdfLinkConfirmTarget").innerText(), "mailto:review@hamzalabs.dev?subject=Review");
    await page.locator("#pdfLinkConfirmCancel").click();
    await page.locator("#pdfLinkConfirmDialog").waitFor({ state: "detached" });
    assert.deepEqual(external, []);

    // Page jump with Arabic-Indic `١٢` and ASCII `12`, then jump to image-only page `3`.
    const pageInput = page.locator("#pdfPageInput");
    await pageInput.fill("١٢");
    await pageInput.press("Enter");
    await page.locator('#wathaeqViewer[data-pdf-page="12"]').waitFor();
    await organizer.locator('[data-page-index="11"] canvas[data-painted]').waitFor();
    assert.ok(await organizer.evaluate(el => el.scrollTop > 0));
    await pageInput.fill("12");
    await pageInput.press("Enter");
    await page.locator('#wathaeqViewer[data-pdf-page="12"]').waitFor();
    await pageInput.fill("3");
    await pageInput.press("Enter");
    await page.locator('#wathaeqViewer[data-pdf-page="3"][data-pdf-image-only="true"]').waitFor();
    await page.locator("#pdfImageOnlyStatus").waitFor();

    // RTL switch mirrors chrome while preserving PDF viewport physical `dir="ltr"` axes.
    await setLang(page, "ar");
    assert.equal(await page.evaluate(() => document.documentElement.dir), "rtl");
    assert.equal(await page.locator("#pdfViewport").getAttribute("dir"), "ltr");
    await setLang(page, "en");

    // Return to page 1, organize by keyboard controls: move page 1 (rot=90) later to index 1,
    // rotate it +90 (90->180), delete page 3 with confirmation, undo delete, redo delete, save copy and reopen.
    await pageInput.fill("1");
    await pageInput.press("Enter");
    await page.locator('#wathaeqViewer[data-pdf-page="1"]').waitFor();

    const originalSlot0 = await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="0"]').getAttribute("data-slot-id");
    assert.ok(originalSlot0);
    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="0"] summary').click();
    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="0"] .pdf-move-later').click();
    await page.locator(`#pdfOrganizerList .pdf-org-item[data-page-index="1"][data-slot-id="${originalSlot0}"]`).waitFor();
    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="1"] summary').click();
    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="1"] .pdf-rotate-cw').click();
    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="1"][data-rotation="180"]').waitFor();
    await organizer.locator('[data-page-index="1"] canvas[data-painted]').waitFor();
    assert.equal(await organizer.getAttribute("data-blank"), null);

    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="2"] summary').click();
    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="2"] .pdf-delete-page').click();
    await page.locator("#pdfDeleteConfirmDialog").waitFor();
    await page.locator("#pdfDeleteConfirmBtn").click();
    await page.locator('#wathaeqViewer[data-pdf-pages="11"]').waitFor();
    await page.locator("#pdfDeleteWarning").waitFor();

    await page.locator("#pdfUndo").click();
    await page.locator('#wathaeqViewer[data-pdf-pages="12"]').waitFor();
    await page.locator("#pdfRedo").click();
    await page.locator('#wathaeqViewer[data-pdf-pages="11"]').waitFor();

    // Save organized incremental copy and reopen it.
    const [download] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    const savedBytes = readFileSync(await download.path());
    assert.ok(savedBytes.length > arabicRotatedPdf.length);

    // A plain digit never starts another app while a file is open, and another app asks
    // before the organized pages are thrown away. Staying keeps them.
    await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
    for (const digit of ["1", "2", "3", "4", "5"]) await page.keyboard.press(digit);
    await page.waitForTimeout(300);
    await page.locator('#wathaeqViewer[data-pdf-pages="11"]').waitFor();
    await page.locator("#commandField").click();
    await page.getByRole("option", { name: /Jadawel|جداول/ }).click();
    await page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"]').waitFor();
    await page.locator("#btnStay").click();
    await page.locator('#wathaeqViewer[data-pdf-pages="11"]').waitFor();
    await closeDoc(page, true);
    await openPdf(page, "organized-copy.pdf", savedBytes);
    await page.locator('#wathaeqViewer[data-pdf-pages="11"]:not([data-pdf-tiles="0"])').waitFor();
    assert.equal(await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="0"]').getAttribute("data-label"), "A-1");
    assert.equal(await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="0"]').getAttribute("data-rotation"), "0");
    assert.equal(await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="1"]').getAttribute("data-label"), "A-2");
    assert.equal(await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="1"]').getAttribute("data-rotation"), "180");

    // Verify reading text and Arabic search highlights match after reopen.
    await page.locator("#pdfSearchInput").fill("العقد");
    await page.locator(".pdf-highlight").first().waitFor();
    const bitmapLabels = await page.locator("#pdfOrganizerList .pdf-org-item").evaluateAll(els =>
      els.map(el => el.getAttribute("data-label")),
    );
    const bitmapReading = await page.locator("#pdfReadingSections .pdf-page-text").allTextContents();
    assert.match(bitmapReading[0], /Page Two Review/);

    // Exercise the forced StraightRgba8 compositor path and compare labels, reading text & highlights.
    const rgbaSession = await openApp(browser, origin, true);
    t.after(() => rgbaSession.context.close());
    await openPdf(rgbaSession.page, "organized-copy.pdf", savedBytes);
    await rgbaSession.page.locator('#enginePanel[data-engine-mode="straight_rgba8"]').waitFor();
    await rgbaSession.page.locator('#wathaeqViewer[data-pdf-pages="11"]:not([data-pdf-tiles="0"])').waitFor();
    await rgbaSession.page.locator("#pdfSearchInput").fill("العقد");
    await rgbaSession.page.locator(".pdf-highlight").first().waitFor();
    const rgbaLabels = await rgbaSession.page.locator("#pdfOrganizerList .pdf-org-item").evaluateAll(els =>
      els.map(el => el.getAttribute("data-label")),
    );
    const rgbaReading = await rgbaSession.page.locator("#pdfReadingSections .pdf-page-text").allTextContents();
    assert.deepEqual(rgbaLabels, bitmapLabels);
    assert.deepEqual(rgbaReading, bitmapReading);

    assert.deepEqual(errors, []);
    assert.deepEqual(rgbaSession.errors, []);
    assert.deepEqual(external, []);
    assert.deepEqual(rgbaSession.external, []);
    assert.ok(state.served.some(s => s.path.includes("maktab-wasm-wathaeq")));
    assert.match(log.join("\n"), /pdf\.open/);
    assert.match(log.join("\n"), /pdf\.preflight/);
    assert.match(log.join("\n"), /pdf\.tile/);
    assert.match(log.join("\n"), /pdf\.organize/);
    assert.match(log.join("\n"), /pdf\.save/);
    assertPdfTelemetryRedacted(log);
  });

  // A source copy must not invoke the PDF writer or disclose an unlocked representation.
  async function originalPdf(page: Page, name: string, bytes: Buffer) {
    for (const lang of ["ar", "en"] as const) {
      await setLang(page, lang);
      await checkSave(page, { name, bytes, readOnly: true, ready: "#wathaeqViewer" }, lang);
      assert.equal(await page.locator("#wathaeqViewer").getAttribute("data-pdf-can-export"), "false");
    }
  }

  test(name + " Wathaeq security, partial previews, ObjStm signatures, real AES-256 R6 unlock/P-bit restriction and 32 MP tiling", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log, external, errors } = await openApp(browser, origin, false);

    // 1. Partial preview (oversized 100 MP image + recursive Form XObject): warning visible in EN & AR, text readable.
    await openPdf(page, "partial.pdf", partialPdf);
    await page.locator('#wathaeqViewer[data-pdf-partial="true"]').waitFor();
    await page.locator("#pdfPartialBanner").waitFor();
    assert.match(await page.locator("#pdfPartialBanner").innerText(), /Partial preview/);
    await page.locator("#pdfReadingToggle").click();
    await page.locator("#pdfReadingSections").getByText(/Partial readable content/).waitFor();
    await setLang(page, "ar");
    assert.match(await page.locator("#pdfPartialBanner").innerText(), /عرض جزئي/);
    await setLang(page, "en");
    await closeDoc(page);

    // 2. Real ObjStm/XRef-stream signed PDF: unverified signature banner in EN & AR, read-only, rewrite refused.
    await openPdf(page, "signed.pdf", signedPdf);
    await page.locator('#wathaeqViewer[data-pdf-signature="unverified"][data-pdf-can-export="false"]').waitFor();
    await page.locator("#pdfSignatureBanner").waitFor();
    assert.match(await page.locator("#pdfSignatureBanner").innerText(), /Signature unverified/);
    await setLang(page, "ar");
    assert.match(await page.locator("#pdfSignatureBanner").innerText(), /تعذّر التحقق/);
    await setLang(page, "en");
    assert.equal(await page.locator("#pdfOrganizerList .pdf-rotate-cw").first().isDisabled(), true);
    await originalPdf(page, "signed.pdf", signedPdf);
    await closeDoc(page);

    // 3. Real AES-256 R6 encrypted PDF: cancel leaves locked; wrong password fails; right password unlocks; rewriting remains disabled.
    const passToken = ["maktab", "pass", "42"].join("-");
    const ownerToken = ["maktab", "owner", "99"].join("-");
    const encryptedBytes = makeAes256R6Pdf(
      asciiTextOps(50, 700, 14, "Encrypted body"),
      passToken,
      ownerToken,
      -4,
      "playwright-r6-locked",
    );
    await openPdf(page, "encrypted.pdf", encryptedBytes);
    await page.locator("#pdfPasswordDialog").waitFor();
    await page.locator("#pdfPasswordCancel").click();
    await page.locator("#pdfLockedNotice").waitFor();
    assert.equal(await page.locator("#wathaeqViewer").getAttribute("data-pdf-locked"), "true");
    await originalPdf(page, "encrypted.pdf", encryptedBytes);
    await closeDoc(page);

    await openPdf(page, "encrypted.pdf", encryptedBytes);
    await page.locator("#pdfPasswordDialog").waitFor();
    await page.locator("#pdfPasswordInput").fill("wrong-pass");
    await page.locator("#pdfPasswordSubmit").click();
    await page.locator("#pdfPasswordError").waitFor();
    await page.locator("#pdfPasswordInput").fill(passToken);
    await page.locator("#pdfPasswordSubmit").click();
    await page.locator('#wathaeqViewer[data-pdf-locked="false"][data-pdf-pages="1"]').waitFor();
    assert.equal(await page.locator("#wathaeqViewer").getAttribute("data-pdf-can-export"), "false");
    await page.locator("#pdfReadingToggle").click();
    await page.locator("#pdfReadingSections").getByText(/Encrypted body/).waitFor();
    await originalPdf(page, "encrypted.pdf", encryptedBytes);
    await closeDoc(page);

    // 4. Real AES-256 R6 encrypted PDF with EMPTY user password + owner password + restricted `/P` bits (-3904):
    //    opens without prompt, detects restricted strictly from `/P`, read-only and export refused.
    const restrictedBytes = makeAes256R6Pdf(
      asciiTextOps(50, 700, 14, "Owner restricted view"),
      "",
      ownerToken,
      -3904,
      "playwright-r6-empty-user-restricted",
    );
    await openPdf(page, "restricted.pdf", restrictedBytes);
    await page.locator('#wathaeqViewer[data-pdf-restricted="true"][data-pdf-can-export="false"]').waitFor();
    await page.locator("#pdfSecurityBanner").waitFor();
    await page.locator("#pdfReadingToggle").click();
    await page.locator("#pdfReadingSections").getByText(/Owner restricted view/).waitFor();
    await originalPdf(page, "restricted.pdf", restrictedBytes);
    await closeDoc(page);

    // 5. 32 MP page at zoom + pan: bounded viewport canvas (never 32 MP), <= 32 MiB tile cache.
    await openPdf(page, "scan-32mp.pdf", make32MpPdf());
    await page.locator('#wathaeqViewer[data-pdf-pages="1"]:not([data-pdf-tiles="0"])').waitFor();
    await page.locator("#pdfZoomIn").click();
    await page.locator("#pdfZoomIn").click();
    await page.locator("#pdfViewport").focus();
    await page.keyboard.press("ArrowRight");
    await page.keyboard.press("ArrowDown");
    const metrics = await page.evaluate(() => {
      const viewer = document.querySelector("#wathaeqViewer")!;
      const canvas = document.querySelector("#engineCanvas") as HTMLCanvasElement;
      return {
        canvasPixels: canvas.width * canvas.height,
        tiles: Number(viewer.getAttribute("data-pdf-tiles")),
        peakCacheBytes: Number(viewer.getAttribute("data-pdf-peak-cache-bytes")),
      };
    });
    assert.ok(metrics.tiles > 0, "expected rendered tiles");
    assert.ok(metrics.canvasPixels <= 2048 * 2048, "no 32 MP backing surface allowed: " + metrics.canvasPixels);
    assert.ok(metrics.peakCacheBytes <= 32 * 1024 * 1024, "tile cache exceeded 32 MiB: " + metrics.peakCacheBytes);

    assert.deepEqual(errors, []);
    assert.deepEqual(external, []);
    assertPdfTelemetryRedacted(log);
  });

  test(name + " Wathaeq: many pictures that are too large stay within the worker's memory, and the page says so", async t => {
    const MIB = 1024 * 1024;
    const { state, origin } = await serve(t);
    state.memory = true;
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin, false);
    await openPdf(page, "too-large.pdf", makeTooLargePicturesPdf(40));
    await page.locator('#wathaeqViewer[data-pdf-pages="40"]:not([data-pdf-tiles="0"])').waitFor();
    const paperIs = (red: boolean) => page.waitForFunction(red => {
      const c = document.querySelector("#engineCanvas") as HTMLCanvasElement | null;
      if (!c || c.width < 150 || c.height < 150) return false;
      const d = c.getContext("2d")?.getImageData(120, 120, 1, 1).data;
      return !!d && d[3] > 200 && d[0] > 200 && (red ? d[1] < 60 : d[1] > 240 && d[2] > 240);
    }, red);
    await paperIs(true);
    const jump = async (number: string) => {
      await page.locator("#pdfPageInput").fill(number);
      await page.locator("#pdfPageInput").press("Enter");
      await page.locator(`#wathaeqViewer[data-pdf-page="${number}"]`).waitFor();
    };
    // Five windows of nine thumbnails cover all forty pages.
    for (const number of ["1", "10", "19", "28", "37"]) {
      await jump(number);
      await page.waitForFunction(index => {
        const all = [...document.querySelectorAll<HTMLCanvasElement>("#pdfOrganizerList .pdf-thumbnail")];
        return all.length === 9 && all.some(c => c.closest(`.active[data-page-index="${index}"]`)) &&
          all.every(c => c.width > 20 && c.height > 20 &&
            c.getContext("2d")!.getImageData(c.width >> 1, c.height >> 1, 1, 1).data[3] > 200);
      }, Number(number) - 1);
    }
    // Idle copies make room for page 37 even after more than 280 MiB of copies.
    await paperIs(true);
    // A single copy over half the cache budget leaves its page empty.
    await jump("40");
    await paperIs(false);
    const banner = page.locator("#pdfPartialBanner");
    assert.match(await banner.innerText(), /pictures that are too large are grey, or their page stays empty/);
    await setLang(page, "ar");
    assert.match(await banner.innerText(), /الصور الأكبر من الحد تظهر رمادية، أو تبقى صفحتها فارغة/);
    const memory = await workerMemory(page);
    t.diagnostic(`worker ${(memory / MIB).toFixed(1)} MiB`);
    // With the 256 MiB for copies that the desktop has, the copies alone would take 250.
    assert.ok(memory < 256 * MIB, `the worker took ${memory} bytes`);
    assert.deepEqual(errors, []);
  });

  test(name + " Wathaeq: Ctrl+S right after a page is turned waits for it, and the file has it", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, external, errors } = await openApp(browser, origin, false);
    await openPdf(page, "arabic-rotated.pdf", arabicRotatedPdf);
    await page.locator('#wathaeqViewer[data-pdf-pages="12"]:not([data-pdf-tiles="0"])').waitFor();
    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="0"] summary').click();
    let downloads = 0;
    page.on("download", () => downloads++);
    const release = await holdWorker(page);
    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="0"] .pdf-rotate-cw').click();
    await page.locator("#btnSaveTop:disabled").waitFor();
    await page.keyboard.press("Control+s");
    await page.waitForTimeout(300);
    assert.equal(downloads, 0, "the page is not turned yet");
    const [file] = await Promise.all([page.waitForEvent("download"), release()]);
    const saved = readFileSync(await file.path());
    assert.ok(saved.length > arabicRotatedPdf.length, "the turned page is in the file");
    assert.match(saved.subarray(arabicRotatedPdf.length).toString("latin1"), /\/Rotate\s+180/);
    assert.deepEqual(errors, []);
    assert.deepEqual(external, []);
  });

  test(name + " Wathaeq worker-crash recovery replays slot order and restores active page by slot", async t => {
    const { state, origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log, external, errors } = await openApp(browser, origin, false);

    // Startup messages for Wathaeq (no Request::Paint): Hello(1), Install(2), Open(3), Describe(4), Inspect(5), RenderTile...
    // Trap after message 12 (during tile render after reorder).
    state.traps = [12];

    await openPdf(page, "arabic-rotated.pdf", arabicRotatedPdf);
    await page.locator('#wathaeqViewer[data-pdf-pages="12"]:not([data-pdf-tiles="0"])').waitFor();
    const originalSlot0 = await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="0"]').getAttribute("data-slot-id");
    assert.ok(originalSlot0);

    // Move page 1 later -> becomes index 1, then zoom in to trigger tile messages & hit the trap.
    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="0"] summary').click();
    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="0"] .pdf-move-later').click();
    await page.locator(`#pdfOrganizerList .pdf-org-item[data-page-index="1"][data-slot-id="${originalSlot0}"]`).waitFor();
    for (let i = 0; i < 6; i++) {
      if ((await page.locator("#enginePanel").getAttribute("data-engine-generation")) === "2") break;
      await page.locator("#pdfZoomIn").click();
      await page.waitForTimeout(100);
    }
    await page.locator('#enginePanel[data-engine-generation="2"][data-engine-status="ready"]').waitFor();
    await page.locator('#wathaeqViewer[data-pdf-pages="12"][data-pdf-rev="1"]').waitFor();

    // After recovery, reordered slot order and active page by slot are preserved!
    assert.equal(
      await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="1"]').getAttribute("data-slot-id"),
      originalSlot0,
    );
    assert.equal(await page.locator("#wathaeqViewer").getAttribute("data-pdf-slot"), originalSlot0);
    assert.match(log.join("\n"), /worker\.trap/);
    assert.match(log.join("\n"), /worker\.replay/);
    assert.deepEqual(errors, []);
    assert.deepEqual(external, []);
    assertPdfTelemetryRedacted(log);
  });

  test(name + " Ctrl+Z and Ctrl+Y undo and redo in a PDF from every place but a field that is typed in, in both languages", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    await openPdf(page, "color-pages.pdf", colorPagesPdf);
    await page.locator('#wathaeqViewer[data-pdf-pages="6"]:not([data-pdf-tiles="0"])').waitFor();
    await watchStepKeys(page);
    await stepButtonsNameTheirKeys(page, "pdfUndo", "pdfRedo", "pageAreaPdf");
    const turned = (deg: number) => page.locator(`#pdfOrganizerList .pdf-org-item[data-page-index="0"][data-rotation="${deg}"]`).waitFor();
    await turned(0);
    const row = page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="0"]');
    await row.locator("summary").click();
    await row.locator(".pdf-rotate-cw").click();
    await turned(90);
    // Right after the turn, wherever that left the focus.
    await pressStep(page, "Control+z");
    await turned(0);
    // The last step is taken back with the button, which turns itself off. The keys work on.
    await pressStep(page, "Control+y");
    await turned(90);
    await page.locator("#pdfUndo:enabled").focus();
    await page.keyboard.press("Enter");
    await turned(0);
    await page.locator("#pdfViewport:focus").waitFor();
    await pressStep(page, "Control+Shift+z");
    await turned(90);
    for (const place of ["#pdfViewport", "#pdfOrganizer", "#pdfZoomIn"]) {
      for (const [undo, redo] of [["Control+z", "Control+y"], ["Meta+z", "Meta+Shift+z"], ["ئ", "غ"]] as const) {
        await page.locator(place).focus();
        await pressStep(page, undo);
        await turned(0);
        await pressStep(page, redo);
        await turned(90);
      }
    }
    // Cmd+Y is the browser's own on a Mac, also in the list of pages.
    await page.locator("#pdfOrganizer").focus();
    await pressStep(page, "Control+z");
    await turned(0);
    await pressStep(page, "Meta+y", false);
    await page.waitForTimeout(300);
    await turned(0);
    await pressStep(page, "Control+y");
    await turned(90);
    // Save is off while an edit is on its way. It is not the editor's, so the page does not
    // take the focus from it.
    await page.locator("#btnSaveTop:enabled").focus();
    await pressStep(page, "Control+z");
    await turned(0);
    await page.locator("#btnSaveTop:enabled").waitFor();
    assert.notEqual(await page.evaluate(() => document.activeElement?.id), "pdfViewport");
    await page.locator("#pdfZoomIn").focus();
    await pressStep(page, "Control+y");
    await turned(90);
    // Quick presses all count, by the keys and with the button.
    for (const deg of [180, 270]) {
      await row.locator("summary").click();
      await row.locator(".pdf-rotate-cw").click();
      await turned(deg);
    }
    let release = await holdWorker(page);
    for (let i = 0; i < 3; i++) await pressStep(page, "Control+z");
    await release();
    await turned(0);
    release = await holdWorker(page);
    for (let i = 0; i < 3; i++) await pressStep(page, "Control+y");
    await release();
    await turned(270);
    release = await holdWorker(page);
    for (let i = 0; i < 2; i++) await page.locator("#pdfUndo").click();
    await release();
    await turned(90);
    for (const field of ["#pdfSearchInput", "#pdfPageInput"]) {
      await page.locator(field).focus();
      await page.keyboard.type("1");
      await pressStep(page, "Control+z", false);
      await page.waitForTimeout(300);
      await turned(90);
    }
    assert.deepEqual(errors, []);
  });

  test(name + " Wathaeq page 5 zoom/rotate canvas pixels, real tile cache hits, and 600-page organizer/jump", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log, external, errors } = await openApp(browser, origin, false);

    // 1. Page 5 (green) vs Page 1 (red): select page 5, zoom, rotate -> canvas shows green page 5 (never red page 1).
    await openPdf(page, "color-pages.pdf", colorPagesPdf);
    await page.locator('#wathaeqViewer[data-pdf-pages="6"]:not([data-pdf-tiles="0"])').waitFor();
    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="4"] .pdf-page-select').click();
    await page.locator('#wathaeqViewer[data-pdf-page="5"]').waitFor();
    await page.locator("#pdfZoomIn").click();
    await page.locator('#wathaeqViewer[data-pdf-zoom="125"]').waitFor();
    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="4"] summary').click();
    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="4"] .pdf-rotate-cw').click();
    await page.locator('#wathaeqViewer[data-pdf-rev="1"][data-pdf-page="5"][data-pdf-rotation="90"]').waitFor();

    await page.waitForFunction(() => {
      const c = document.querySelector("#engineCanvas") as HTMLCanvasElement | null;
      if (!c || c.width < 150 || c.height < 150) return false;
      const ctx = c.getContext("2d");
      if (!ctx) return false;
      const d = ctx.getImageData(120, 120, 1, 1).data;
      return d[1] > 140 && d[0] < 80 && d[3] > 200;
    });

    // Switch to page 1 (red) and back to page 5 (green) -> real pixel cache hit restores green page 5.
    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="0"] .pdf-page-select').click();
    await page.locator('#wathaeqViewer[data-pdf-page="1"]').waitFor();
    await page.waitForFunction(() => {
      const c = document.querySelector("#engineCanvas") as HTMLCanvasElement | null;
      const ctx = c?.getContext("2d");
      if (!ctx) return false;
      const d = ctx.getImageData(120, 120, 1, 1).data;
      return d[0] > 170 && d[1] < 80 && d[3] > 200;
    });
    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="4"] .pdf-page-select').click();
    await page.locator('#wathaeqViewer[data-pdf-page="5"]:not([data-pdf-cache-hits="0"])').waitFor();
    await page.waitForFunction(() => {
      const c = document.querySelector("#engineCanvas") as HTMLCanvasElement | null;
      const ctx = c?.getContext("2d");
      if (!ctx) return false;
      const d = ctx.getImageData(120, 120, 1, 1).data;
      return d[1] > 140 && d[0] < 80 && d[3] > 200;
    });
    await closeDoc(page, true);

    // 2. 600-page PDF (past MAX_PDF_SUMMARY_PAGES = 512): O(1) move page 3, jump to page 590 (blue).
    await openPdf(page, "large-600.pdf", sixHundredPagePdf);
    await page.locator('#wathaeqViewer[data-pdf-pages="600"]:not([data-pdf-tiles="0"])').waitFor();
    const slotPage3 = await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="2"]').getAttribute("data-slot-id");
    assert.ok(slotPage3);
    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="2"] summary').click();
    await page.locator('#pdfOrganizerList .pdf-org-item[data-page-index="2"] .pdf-move-later').click();
    await page.locator(`#pdfOrganizerList .pdf-org-item[data-page-index="3"][data-slot-id="${slotPage3}"]`).waitFor();
    await page.locator('#wathaeqViewer[data-pdf-rev="1"][data-pdf-pages="600"]').waitFor();

    await page.locator("#pdfPageInput").fill("590");
    await page.locator("#pdfPageInput").press("Enter");
    await page.locator('#wathaeqViewer[data-pdf-page="590"]').waitFor();
    const slotPage590 = await page.locator("#wathaeqViewer").getAttribute("data-pdf-slot");
    assert.ok(slotPage590);
    await page.waitForFunction(() => {
      const c = document.querySelector("#engineCanvas") as HTMLCanvasElement | null;
      if (!c || c.width < 150 || c.height < 150) return false;
      const ctx = c.getContext("2d");
      if (!ctx) return false;
      const d = ctx.getImageData(120, 120, 1, 1).data;
      return d[2] > 150 && d[0] < 80 && d[3] > 200;
    });

    // Walk page 590 up twice with Alt+ArrowUp (590 -> 589 -> 588) and back down once (-> 589),
    // proving active_slot stays locked onto the moved page past 512.
    await page.locator("#pdfOrganizer").focus();
    await page.keyboard.press("Alt+ArrowUp");
    await page.locator(`#wathaeqViewer[data-pdf-page="589"][data-pdf-slot="${slotPage590}"]`).waitFor();
    await page.keyboard.press("Alt+ArrowUp");
    await page.locator(`#wathaeqViewer[data-pdf-page="588"][data-pdf-slot="${slotPage590}"]`).waitFor();
    await page.keyboard.press("Alt+ArrowDown");
    await page.locator(`#wathaeqViewer[data-pdf-page="589"][data-pdf-slot="${slotPage590}"]`).waitFor();

    assert.deepEqual(errors, []);
    assert.deepEqual(external, []);
    assertPdfTelemetryRedacted(log);
  });
}
