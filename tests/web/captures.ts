/**
 * Capture full-window (1440x900) screenshots of the staged Maktab web shell in Chromium
 * across Arabic & English and dark & light themes:
 * - Launcher (home)
 * - Nosos (bilingual DOCX)
 * - Jadawel (RTL frozen sheet)
 * - Shara2e7 editor + Presenter console + isolated Audience window
 * - Rosoom (bilingual approval workflow .drawio)
 * - Wathaeq (PDF viewer with search)
 *
 * Note: Search across shared documents and the Templates Gallery live in the authenticated
 * regional workspace services (S06-03) and are not mounted as anonymous shell routes yet,
 * so they are skipped here until wired into the web shell.
 */

import { mkdirSync, readFileSync } from "node:fs";
import { once } from "node:events";
import { createServer } from "node:http";
import { join } from "node:path";
import { crc32, gzipSync } from "node:zlib";
import { chromium, type Page } from "playwright";
import { CANONICAL_HOST, handleRequest } from "../../workers/edge-gateway/src/index.ts";

const publicDir = "workers/edge-gateway/public";
const outDir = process.argv[2] ?? "web-captures";
mkdirSync(outDir, { recursive: true });

const rtlFrozenXlsx = readFileSync(new URL("./fixtures/rtl-frozen.xlsx", import.meta.url));
const notesPptx = readFileSync(new URL("./fixtures/notes.pptx", import.meta.url));

function zip(entries: [string, Buffer][]): Buffer {
  const parts: Buffer[] = [];
  const directory: Buffer[] = [];
  let offset = 0;
  for (const [name, data] of entries) {
    const file = Buffer.from(name);
    const fields = Buffer.alloc(26);
    fields.writeUInt16LE(20, 0);
    fields.writeUInt32LE(crc32(data), 10);
    fields.writeUInt32LE(data.length, 14);
    fields.writeUInt32LE(data.length, 18);
    fields.writeUInt16LE(file.length, 22);
    const local = Buffer.concat([Buffer.from("PK\x03\x04", "latin1"), fields, file, data]);
    const tail = Buffer.alloc(14);
    tail.writeUInt32LE(offset, 10);
    directory.push(Buffer.concat([Buffer.from("PK\x01\x02\x14\x00", "latin1"), fields, tail, file]));
    parts.push(local);
    offset += local.length;
  }
  const central = Buffer.concat(directory);
  const end = Buffer.alloc(22);
  end.write("PK\x05\x06", 0, "latin1");
  end.writeUInt16LE(entries.length, 8);
  end.writeUInt16LE(entries.length, 10);
  end.writeUInt32LE(central.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...parts, central, end]);
}

const esc = (s: string) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

function para(text: string, rtl = false, bold = false): string {
  const ppr = rtl ? "<w:pPr><w:bidi/></w:pPr>" : "";
  const rpr = `${rtl ? "<w:rtl/>" : ""}${bold ? "<w:b/>" : ""}`;
  return `<w:p>${ppr}<w:r>${rpr ? `<w:rPr>${rpr}</w:rPr>` : ""}<w:t xml:space="preserve">${esc(text)}</w:t></w:r></w:p>`;
}

function sampleDocx(lang: "ar" | "en"): Buffer {
  const docxType = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
  const body = lang === "ar"
    ? [
        para("دار الخزف / Clay Studio — مبيعات الربع الثالث 2027", true, true),
        para("ارتفعت المبيعات من 80 ألف ريال في الربع الثالث من 2026 إلى 100 ألف ريال في الربع نفسه من 2027، بنمو سنوي قدره 25%.", true),
        para("أبرز النتائج", true, true),
        para("• استحوذ فرع النخيل على نصف المبيعات بفضل طلبات المطاعم.", true),
        para("• باع فرع الميناء 240 قطعة من مجموعة المائدة الجديدة.", true),
        para("• انخفض وقت تجهيز الطلبات من 5 أيام إلى 3 أيام.", true),
        para("English summary: Weekend restaurant orders drove half of Q3 revenue.", false),
      ].join("")
    : [
        para("Loom Yard — Workshop sales / Q2 2027", false, true),
        para("Weekend classes filled first. Adding a second Saturday session helped the weaving studio reach 480 bookings, up from 400 in Q1.", false),
        para("Booking highlights", false, true),
        para("• First-time weavers booked 288 places, or 60% of the total.", false),
        para("• The new Saturday session filled 72 of its 80 seats.", false),
        para("• Evening classes drew 36 more bookings than last quarter.", false),
        para("ملخّص عربي: بلغت حجوزات ورش النسيج 480 مقعدًا خلال الربع الثاني.", true),
      ].join("");

  const doc = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>${body}</w:body></w:document>`;
  const types = `<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="${docxType}.main+xml"/></Types>`;
  const rels = `<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>`;
  return zip([
    ["[Content_Types].xml", Buffer.from(types)],
    ["_rels/.rels", Buffer.from(rels)],
    ["word/document.xml", Buffer.from(doc)],
  ]);
}

function sampleDrawio(lang: "ar" | "en"): Buffer {
  const nodes = lang === "ar"
    ? [
        ["n1", "استلام الطلب", 540, 60, 170, 64, "rounded=1;fillColor=#e6f7f5;strokeColor=#06b6d4;"],
        ["n2", "مراجعة الملف", 300, 60, 170, 64, "rounded=1;fillColor=#eef6ff;strokeColor=#3b82f6;"],
        ["n3", "اعتماد؟", 110, 44, 110, 96, "rhombus;fillColor=#fff7e6;strokeColor=#e0ad48;"],
        ["n4", "توقيع العقد", 100, 210, 150, 64, "rounded=1;fillColor=#e6f7f5;strokeColor=#10b981;"],
        ["n5", "طلب تعديلات", 300, 210, 170, 64, "rounded=1;fillColor=#fff1f2;strokeColor=#f43f5e;"],
      ]
    : [
        ["n1", "New request", 60, 60, 160, 64, "rounded=1;fillColor=#e6f7f5;strokeColor=#06b6d4;"],
        ["n2", "Legal review", 280, 60, 160, 64, "rounded=1;fillColor=#eef6ff;strokeColor=#3b82f6;"],
        ["n3", "Approve?", 500, 44, 110, 96, "rhombus;fillColor=#fff7e6;strokeColor=#e0ad48;"],
        ["n4", "Sign agreement", 480, 210, 160, 64, "rounded=1;fillColor=#e6f7f5;strokeColor=#10b981;"],
        ["n5", "Revise draft", 280, 210, 160, 64, "rounded=1;fillColor=#fff1f2;strokeColor=#f43f5e;"],
      ];
  const edges = lang === "ar"
    ? [
        ["e1", "", "n1", "n2"],
        ["e2", "", "n2", "n3"],
        ["e3", "نعم", "n3", "n4"],
        ["e4", "إعادة", "n3", "n5"],
      ]
    : [
        ["e1", "", "n1", "n2"],
        ["e2", "", "n2", "n3"],
        ["e3", "Yes", "n3", "n4"],
        ["e4", "Revise", "n3", "n5"],
      ];
  const cells = [
    ...nodes.map(([id, val, x, y, w, h, st]) =>
      `<mxCell id="${id}" value="${esc(String(val))}" style="${st}" vertex="1" parent="1"><mxGeometry x="${x}" y="${y}" width="${w}" height="${h}" as="geometry"/></mxCell>`),
    ...edges.map(([id, val, src, tgt]) =>
      `<mxCell id="${id}" value="${esc(val)}" style="edgeStyle=orthogonalEdgeStyle;" edge="1" parent="1" source="${src}" target="${tgt}"><mxGeometry relative="1" as="geometry"/></mxCell>`),
  ].join("");
  return Buffer.from(`<mxfile><diagram id="p1" name="Approval"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>${cells}</root></mxGraphModel></diagram></mxfile>`, "utf8");
}

function samplePdf(): Buffer {
  const lines = [
    "BT /F1 20 Tf 72 740 Td (Supply Agreement - Laboratory Equipment) Tj ET",
    "BT /F1 12 Tf 72 708 Td (Reference: LAB / 2026-084   Date: 18/11/2026) Tj ET",
    "BT /F1 12 Tf 72 672 Td (Supplier: Madar Al-Ayina Scientific Supply) Tj ET",
    "BT /F1 12 Tf 72 652 Td (Buyer: Rawafid Research Laboratory Center) Tj ET",
    "BT /F1 12 Tf 72 612 Td (Item 1: Binocular Optical Microscope   Qty 6   Total: 19,200 SAR) Tj ET",
    "BT /F1 12 Tf 72 590 Td (Item 2: Benchtop Centrifuge            Qty 2   Total:  9,200 SAR) Tj ET",
    "BT /F1 12 Tf 72 568 Td (Item 3: Analytical Balance             Qty 4   Total:  7,400 SAR) Tj ET",
    "BT /F1 13 Tf 72 532 Td (Contract Total including installation: 35,800 SAR) Tj ET",
    "BT /F1 11 Tf 72 492 Td (Payment: 50 percent on signing, balance after calibration report.) Tj ET",
    "BT /F1 11 Tf 72 472 Td (Warranty: 12 months replacement for defective instruments.) Tj ET",
  ].join("\n");
  const stream = Buffer.from(lines, "latin1");
  const objs = [
    "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
    "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
    "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\nendobj\n",
    "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n",
    `5 0 obj\n<< /Length ${stream.length} >>\nstream\n${lines}\nendstream\nendobj\n`,
  ];
  let out = "%PDF-1.4\n";
  const offs: number[] = [];
  for (const o of objs) {
    offs.push(Buffer.byteLength(out, "latin1"));
    out += o;
  }
  const xref = Buffer.byteLength(out, "latin1");
  out += `xref\n0 ${objs.length + 1}\n0000000000 65535 f \n`;
  for (const off of offs) out += `${String(off).padStart(10, "0")} 00000 n \n`;
  out += `trailer\n<< /Size ${objs.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return Buffer.from(out, "latin1");
}

async function setLang(page: Page, lang: "ar" | "en") {
  if ((await page.evaluate(() => document.documentElement.lang)) !== lang) {
    await page.locator(`#langToggle[data-lang="${lang}"]`).click();
    await page.waitForFunction(l => document.documentElement.lang === l, lang, { timeout: 20_000 });
  }
}

async function setTheme(page: Page, theme: "dark" | "light") {
  if ((await page.evaluate(() => document.documentElement.getAttribute("data-theme"))) !== theme) {
    await page.locator("#themeToggle").click();
    await page.waitForFunction(t => document.documentElement.getAttribute("data-theme") === t, theme, { timeout: 10_000 });
  }
}

async function closeIfOpen(page: Page) {
  const close = page.locator("#btnCloseDoc");
  if (await close.isVisible().catch(() => false)) {
    await close.click();
    const discard = page.locator("#btnDiscardClose");
    if (await discard.isVisible().catch(() => false)) await discard.click();
    await page.locator("#btnOpenMain").waitFor({ timeout: 15_000 });
  }
}

async function main() {
  const server = createServer(async (req, res) => {
    const response = await handleRequest(new Request("https://" + CANONICAL_HOST + req.url, { method: req.method }), {
      ASSETS: {
        async fetch(request) {
          const asset = new URL(request.url).pathname;
          const raw = readFileSync(join(publicDir, asset));
          if (asset.endsWith(".woff2") || asset.endsWith(".bin")) return new Response(raw);
          return new Response(gzipSync(raw, { level: 9 }), { headers: { "content-encoding": "gzip" } });
        },
      },
    });
    const body = Buffer.from(await response.arrayBuffer());
    res.writeHead(response.status, Object.fromEntries(response.headers));
    res.end(body);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const addr = server.address();
  if (!addr || typeof addr === "string") throw new Error("Failed to bind server");
  const origin = `http://127.0.0.1:${addr.port}`;

  const browser = await chromium.launch({ headless: true });
  const pdfBytes = samplePdf();

  try {
    for (const lang of ["ar", "en"] as const) {
      for (const theme of ["dark", "light"] as const) {
        const context = await browser.newContext({
          locale: lang === "ar" ? "ar-SA" : "en-US",
          viewport: { width: 1440, height: 900 },
          reducedMotion: "reduce",
        });
        const page = await context.newPage();
        await page.goto(origin);
        await page.locator("#btnOpenMain").waitFor({ timeout: 20_000 });
        await page.evaluate(() => document.fonts.ready);
        await setLang(page, lang);
        await setTheme(page, theme);
        await page.waitForTimeout(250);

        const tag = `${lang}-${theme}`;

        // 1. Launcher
        await page.screenshot({ path: join(outDir, `web-launcher-${tag}.png`) });

        // 2. Nosos DOCX
        await page.locator("#fileInput").setInputFiles({
          name: lang === "ar" ? "دار-الخزف.docx" : "Loom-Yard.docx",
          mimeType: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
          buffer: sampleDocx(lang),
        });
        await page.locator("#editorView.active").waitFor({ timeout: 20_000 });
        await page.waitForTimeout(700);
        await page.screenshot({ path: join(outDir, `web-nosos-${tag}.png`) });
        await closeIfOpen(page);

        // 3. Jadawel XLSX
        await page.locator("#fileInput").setInputFiles({
          name: "sales-rtl.xlsx",
          mimeType: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
          buffer: rtlFrozenXlsx,
        });
        await page.locator("#jadawelWorkspace").waitFor({ timeout: 20_000 });
        await page.waitForTimeout(700);
        await page.screenshot({ path: join(outDir, `web-jadawel-${tag}.png`) });
        await closeIfOpen(page);

        // 4. Shara2e7 Editor + Presenter
        await page.locator("#fileInput").setInputFiles({
          name: "deck.pptx",
          mimeType: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
          buffer: notesPptx,
        });
        await page.locator("#shara2e7BeginEdit").waitFor({ timeout: 20_000 });
        await page.locator("#shara2e7BeginEdit").click();
        await page.locator("#shara2e7SlideList").waitFor({ timeout: 15_000 });
        await page.waitForTimeout(700);
        await page.screenshot({ path: join(outDir, `web-shara2e7-${tag}.png`) });

        const popupPromise = context.waitForEvent("page", { timeout: 10_000 }).catch(() => null);
        await page.locator("#shara2e7PresentBtn").click();
        await page.locator("#presenterConsole").waitFor({ timeout: 15_000 });
        await page.waitForTimeout(600);
        await page.screenshot({ path: join(outDir, `web-presenter-${tag}.png`) });
        const popup = await popupPromise;
        if (popup) {
          await popup.setViewportSize({ width: 1440, height: 900 });
          await popup.waitForTimeout(400);
          await popup.screenshot({ path: join(outDir, `web-audience-${tag}.png`) });
          await popup.close();
        }
        await page.keyboard.press("Escape");
        await page.waitForTimeout(200);
        await closeIfOpen(page);

        // 5. Rosoom .drawio
        await page.locator("#fileInput").setInputFiles({
          name: lang === "ar" ? "اعتماد-العقود.drawio" : "contract-approval.drawio",
          mimeType: "application/vnd.jgraph.mxfile",
          buffer: sampleDrawio(lang),
        });
        await page.locator("#rosoomEditor").waitFor({ timeout: 20_000 });
        await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor({ timeout: 20_000 });
        await page.waitForTimeout(700);
        await page.screenshot({ path: join(outDir, `web-rosoom-${tag}.png`) });
        await closeIfOpen(page);

        // 6. Wathaeq PDF
        await page.locator("#fileInput").setInputFiles({
          name: "supply-contract.pdf",
          mimeType: "application/pdf",
          buffer: pdfBytes,
        });
        await page.locator('#wathaeqViewer:not([data-pdf-tiles="0"])').waitFor({ timeout: 20_000 });
        await page.waitForTimeout(700);
        await page.screenshot({ path: join(outDir, `web-wathaeq-${tag}.png`) });
        await closeIfOpen(page);

        await context.close();
      }
    }
  } finally {
    await browser.close();
    server.close();
  }
  console.log(`Captured web screenshots in ${outDir}`);
}

main().catch(err => {
  console.error(err);
  process.exit(1);
});
