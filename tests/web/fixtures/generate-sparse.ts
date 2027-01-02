/**
 * Deterministic OOXML `.xlsx` fixture generator for S01-05 browser tests.
 *
 * Generates `rtl-frozen.xlsx`, `calendar.xlsx`, and on-the-fly sparse 500k-row
 * workbooks using Node's built-in `node:zlib` without external dependencies.
 */

import { writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { crc32, deflateRawSync } from "node:zlib";

export interface XlsxCell {
  readonly ref: string;
  readonly value?: string | number;
  readonly formula?: string;
  readonly type?: "s" | "str" | "n" | "b" | "e";
  readonly bold?: boolean;
}

export interface XlsxSheetSpec {
  readonly name: string;
  readonly rtl?: boolean;
  readonly frozenRows?: number;
  readonly frozenCols?: number;
  readonly protected?: boolean;
  readonly merges?: readonly string[];
  readonly hiddenRows?: readonly number[];
  /** Width of the columns from B to D, in characters. */
  readonly wide?: number;
  readonly cells: readonly XlsxCell[];
}

export interface XlsxWorkbookSpec {
  readonly date1904?: boolean;
  readonly sheets: readonly XlsxSheetSpec[];
}

export function buildZip(entries: readonly [string, Buffer][]): Buffer {
  const localParts: Buffer[] = [];
  const centralParts: Buffer[] = [];
  let offset = 0;

  for (const [name, data] of entries) {
    const nameBuf = Buffer.from(name, "utf8");
    const deflated = deflateRawSync(data, { level: 6 });
    const crc = crc32(data);

    const local = Buffer.alloc(30 + nameBuf.length);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0, 6);
    local.writeUInt16LE(8, 8);
    local.writeUInt32LE(0, 10);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(deflated.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(nameBuf.length, 26);
    local.writeUInt16LE(0, 28);
    nameBuf.copy(local, 30);

    const central = Buffer.alloc(46 + nameBuf.length);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(0, 8);
    central.writeUInt16LE(8, 10);
    central.writeUInt32LE(0, 12);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(deflated.length, 20);
    central.writeUInt32LE(data.length, 24);
    central.writeUInt16LE(nameBuf.length, 28);
    central.writeUInt16LE(0, 30);
    central.writeUInt16LE(0, 32);
    central.writeUInt16LE(0, 34);
    central.writeUInt16LE(0, 36);
    central.writeUInt32LE(0, 38);
    central.writeUInt32LE(offset, 42);
    nameBuf.copy(central, 46);

    localParts.push(local, deflated);
    centralParts.push(central);
    offset += local.length + deflated.length;
  }

  const centralBuf = Buffer.concat(centralParts);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(centralBuf.length, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20);

  return Buffer.concat([...localParts, centralBuf, eocd]);
}

function xmlEscape(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
}

function rowNumberOf(ref: string): number {
  const m = /(\d+)$/.exec(ref);
  return m ? Number(m[1]) : 1;
}

function renderSheetXml(spec: XlsxSheetSpec): string {
  const rows = new Map<number, XlsxCell[]>();
  for (const cell of spec.cells) {
    const r = rowNumberOf(cell.ref);
    const list = rows.get(r) ?? [];
    list.push(cell);
    rows.set(r, list);
  }
  const hiddenSet = new Set(spec.hiddenRows ?? []);
  for (const hr of hiddenSet) {
    if (!rows.has(hr)) rows.set(hr, []);
  }
  const sortedRows = [...rows.keys()].sort((a, b) => a - b);

  const paneXml =
    (spec.frozenRows ?? 0) > 0 || (spec.frozenCols ?? 0) > 0
      ? `<pane xSplit="${spec.frozenCols ?? 0}" ySplit="${spec.frozenRows ?? 0}" topLeftCell="B2" activePane="bottomRight" state="frozen"/>`
      : "";
  const rtlAttr = spec.rtl ? ` rightToLeft="1"` : "";
  const sheetViews = `<sheetViews><sheetView workbookViewId="0"${rtlAttr}>${paneXml}</sheetView></sheetViews>`;

  const rowXml = sortedRows
    .map((r) => {
      const hiddenAttr = hiddenSet.has(r) ? ` hidden="1"` : "";
      const cells = (rows.get(r) ?? [])
        .map((c) => {
          const style = c.bold ? ` s="1"` : "";
          if (c.formula !== undefined) {
            const vXml = c.value !== undefined ? `<v>${xmlEscape(String(c.value))}</v>` : "";
            const tAttr = typeof c.value === "string" ? ` t="str"` : "";
            return `<c r="${c.ref}"${style}${tAttr}><f>${xmlEscape(c.formula)}</f>${vXml}</c>`;
          }
          if (typeof c.value === "number") {
            return `<c r="${c.ref}"${style}><v>${c.value}</v></c>`;
          }
          if (typeof c.value === "string") {
            return `<c r="${c.ref}"${style} t="inlineStr"><is><t>${xmlEscape(c.value)}</t></is></c>`;
          }
          return `<c r="${c.ref}"${style}/>`;
        })
        .join("");
      return `<row r="${r}"${hiddenAttr}>${cells}</row>`;
    })
    .join("");

  const protectionXml = spec.protected
    ? `<sheetProtection sheet="1" objects="1" scenarios="1"/>`
    : "";
  const mergesXml =
    spec.merges && spec.merges.length > 0
      ? `<mergeCells count="${spec.merges.length}">${spec.merges
          .map((m) => `<mergeCell ref="${m}"/>`)
          .join("")}</mergeCells>`
      : "";

  return (
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>` +
    `<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">` +
    sheetViews +
    (spec.wide ? `<cols><col min="2" max="4" width="${spec.wide}" customWidth="1"/></cols>` : "") +
    `<sheetData>${rowXml}</sheetData>` +
    protectionXml +
    mergesXml +
    `</worksheet>`
  );
}

export function buildXlsx(spec: XlsxWorkbookSpec): Buffer {
  const sheetOverrides = spec.sheets
    .map(
      (_, idx) =>
        `<Override PartName="/xl/worksheets/sheet${idx + 1}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>`,
    )
    .join("");
  const contentTypes =
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>` +
    `<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">` +
    `<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>` +
    `<Default Extension="xml" ContentType="application/xml"/>` +
    `<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>` +
    `<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>` +
    sheetOverrides +
    `</Types>`;

  const rootRels =
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>` +
    `<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">` +
    `<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>` +
    `</Relationships>`;

  const sheetNodes = spec.sheets
    .map(
      (s, idx) =>
        `<sheet name="${xmlEscape(s.name)}" sheetId="${idx + 1}" r:id="rId${idx + 1}"/>`,
    )
    .join("");
  const wbProps = spec.date1904 ? `<workbookPr date1904="1"/>` : `<workbookPr/>`;
  const workbookXml =
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>` +
    `<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">` +
    wbProps +
    `<sheets>${sheetNodes}</sheets>` +
    `</workbook>`;

  const wbRels =
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>` +
    `<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">` +
    spec.sheets
      .map(
        (_, idx) =>
          `<Relationship Id="rId${idx + 1}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet${idx + 1}.xml"/>`,
      )
      .join("") +
    `<Relationship Id="rId${spec.sheets.length + 1}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>` +
    `</Relationships>`;

  const stylesXml =
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>` +
    `<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">` +
    `<fonts count="2"><font><sz val="11"/><name val="Carlito"/></font><font><b/><sz val="11"/><name val="Carlito"/></font></fonts>` +
    `<fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>` +
    `<borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>` +
    `<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>` +
    `<cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>` +
    `<xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/></cellXfs>` +
    `</styleSheet>`;

  const entries: [string, Buffer][] = [
    ["[Content_Types].xml", Buffer.from(contentTypes, "utf8")],
    ["_rels/.rels", Buffer.from(rootRels, "utf8")],
    ["xl/workbook.xml", Buffer.from(workbookXml, "utf8")],
    ["xl/_rels/workbook.xml.rels", Buffer.from(wbRels, "utf8")],
    ["xl/styles.xml", Buffer.from(stylesXml, "utf8")],
  ];
  spec.sheets.forEach((s, idx) => {
    entries.push([`xl/worksheets/sheet${idx + 1}.xml`, Buffer.from(renderSheetXml(s), "utf8")]);
  });
  return buildZip(entries);
}

/** RTL sheet with frozen header row/col, Arabic text, cached formula, unsupported fn, and second sheet. */
export function buildRtlFrozenXlsx(): Buffer {
  return buildXlsx({
    sheets: [
      {
        name: "الميزانية",
        rtl: true,
        frozenRows: 1,
        frozenCols: 1,
        merges: ["B2:C2"],
        hiddenRows: [6],
        cells: [
          { ref: "A1", value: 10 },
          { ref: "A2", value: 20 },
          { ref: "A3", value: 30 },
          // Deliberately stale cached value 999 proves cache-first load without silent recalc.
          { ref: "A4", formula: "SUM(A1:A3)", value: 999 },
          // Unsupported function with cached value 77 proves incomplete recalc disclosure.
          { ref: "A5", formula: "CUSTOM_UNSUPPORTED(A1)", value: 77 },
          { ref: "B1", value: "البند" },
          { ref: "B2", value: "مَبْلَغ ١٢٣" },
          { ref: "B3", formula: "[1]ExternalBook!A1", value: "" },
        ],
      },
      {
        name: "محمية",
        rtl: true,
        protected: true,
        cells: [{ ref: "A1", value: "=CMD|' /C calc'!A0" }],
      },
    ],
  });
}

/** Calendar fixture testing TODAY() and HIJRI.TODAY() under 1900 epoch with stale cached values. */
export function buildCalendarXlsx(date1904 = false): Buffer {
  return buildXlsx({
    date1904,
    sheets: [
      {
        name: "التقويم",
        rtl: true,
        cells: [
          { ref: "A1", formula: "TODAY()", value: 11111 },
          { ref: "A2", formula: "HIJRI.TODAY()", value: 22222 },
          { ref: "B1", value: "اليوم" },
        ],
      },
    ],
  });
}

/** An empty sheet, and four with the same words in one cell: Latin, Latin in bold, Arabic,
 * Arabic in bold. */
export function buildBoldXlsx(): Buffer {
  const sheet = (name: string, value?: string, bold = false) =>
    ({ name, wide: 40, cells: value ? [{ ref: "C3", value, bold }] : [] });
  const [latin, arabic] = ["Total revenue by region", "إجمالي الإيرادات حسب المنطقة"];
  return buildXlsx({
    sheets: [
      sheet("Empty"), sheet("Latin", latin), sheet("Latin bold", latin, true),
      sheet("Arabic", arabic), sheet("Arabic bold", arabic, true),
    ],
  });
}

/** Sparse 500k-row workload respecting the engine edit ceiling with bounded viewport DOM. */
export function buildSparseWorkloadXlsx(maxRow = 500_000): Buffer {
  const cells: XlsxCell[] = [
    { ref: "A1", value: 100 },
    { ref: "A2", value: 200 },
    { ref: "A3", formula: "SUM(A1:A2)", value: 300 },
    { ref: `A${maxRow}`, value: "Row500k" },
    { ref: `B${maxRow}`, value: 500000 },
  ];
  return buildXlsx({
    sheets: [
      {
        name: "Sparse500k",
        rtl: false,
        cells,
      },
    ],
  });
}

/** What another program saved: B1 needs a function that is not known here, and C1 reads B1. */
export function buildMysteryXlsx(): Buffer {
  return buildXlsx({
    sheets: [{
      name: "Mystery",
      cells: [
        { ref: "A1", value: 5 },
        { ref: "B1", formula: "MYSTERY(A1)", value: 10 },
        { ref: "C1", formula: "B1+1", value: 11 },
      ],
    }],
  });
}

/** Keyboard-navigation fixture: A1:A50 filled (past viewport), vertical merge C2:C4, C5/C6 below. */
export function buildKeyboardNavXlsx(): Buffer {
  const cells: XlsxCell[] = [];
  for (let r = 1; r <= 50; r++) {
    cells.push({ ref: `A${r}`, value: r });
  }
  cells.push(
    { ref: "C2", value: "MergeHead" },
    { ref: "C5", value: "BelowMerge" },
    { ref: "C6", value: "Row6" },
    { ref: "G1", value: "FillHead" },
    { ref: "J1", value: "Uneven" },
  );
  return buildXlsx({
    sheets: [
      {
        name: "NavSheet",
        rtl: false,
        merges: ["C2:C4", "G1:H1", "G2:H2", "J1:J2", "J3:J5"],
        cells,
      },
    ],
  });
}

/**
 * Two small sheets for random input: values, gaps and merged cells close to A1, so data
 * edges and merges are met often.
 */
export function buildRandomInputXlsx(): Buffer {
  const cells: XlsxCell[] = [];
  for (let r = 1; r <= 6; r++) cells.push({ ref: `A${r}`, value: r });
  cells.push(
    { ref: "C2", value: "Merged" },
    { ref: "D1", value: "d1" },
    { ref: "D2", value: "d2" },
    { ref: "D3", value: "d3" },
    { ref: "F1", value: "Wide" },
    { ref: "B8", value: 8 },
    { ref: "E9", value: "e9" },
  );
  return buildXlsx({
    sheets: [
      { name: "Mixed", rtl: false, merges: ["C2:C4", "F1:G1", "F2:G2", "B5:C5"], cells },
      { name: "Plain", rtl: false, merges: [], cells: [{ ref: "B2", value: "b2" }, { ref: "B3", value: 3 }] },
    ],
  });
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const here = dirname(fileURLToPath(import.meta.url));
  writeFileSync(join(here, "rtl-frozen.xlsx"), buildRtlFrozenXlsx());
  writeFileSync(join(here, "calendar.xlsx"), buildCalendarXlsx(false));
  console.log("Generated rtl-frozen.xlsx and calendar.xlsx");
}
