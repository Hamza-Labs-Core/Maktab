/**
 * Workbooks that are small as files and large once unpacked: pictures and sheets close to
 * what the engine allows of each.
 */
import { randomBytes } from "node:crypto";
import { crc32, deflateSync } from "node:zlib";
import { buildZip } from "./generate-sparse.ts";

const OFFICE = "http://schemas.openxmlformats.org";
const RELS = `${OFFICE}/officeDocument/2006/relationships`;

/** An RGBA picture. Part of every row is noise, so the ZIP does not look like a bomb. */
function png(side: number, level: number): Buffer {
  const row = side * 4 + 1;
  const rows = Buffer.alloc(row * side, 0xc8);
  const noise = Math.ceil(row / 50);
  for (let y = 0; y < side; y++) {
    rows[y * row] = 0;
    randomBytes(noise).copy(rows, y * row + 1);
  }
  const chunk = (name: string, data: Buffer) => {
    const body = Buffer.concat([Buffer.from(name), data]);
    const ends = Buffer.alloc(8);
    ends.writeUInt32BE(data.length, 0);
    ends.writeUInt32BE(crc32(body), 4);
    return Buffer.concat([ends.subarray(0, 4), body, ends.subarray(4)]);
  };
  const head = Buffer.alloc(13);
  head.writeUInt32BE(side, 0);
  head.writeUInt32BE(side, 4);
  head.set([8, 6, 0, 0, 0], 8);
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", head),
    chunk("IDAT", deflateSync(rows, { level })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

export interface Large {
  /** Pictures on the first sheet, all in view, and the pixels of a side. */
  readonly pictures: number;
  readonly side: number;
  /** Compression of the pictures: 0 keeps every pixel as bytes of the file. */
  readonly level: number;
  readonly sheets: number;
  /** Bytes of filling in each sheet. */
  readonly filling: number;
}

export function buildLargeXlsx(large: Large): { file: Buffer; unpacked: number } {
  const xml = (body: string) => Buffer.from(`<?xml version="1.0" encoding="UTF-8"?>${body}`);
  const links = (all: [string, string][]) =>
    xml(
      `<Relationships xmlns="${OFFICE}/package/2006/relationships">` +
        all.map(([kind, to], i) => `<Relationship Id="rId${i + 1}" Type="${RELS}/${kind}" Target="${to}"/>`).join("") +
        "</Relationships>",
    );
  const numbers = (count: number) => Array.from({ length: count }, (_, i) => i + 1);
  const sheets = numbers(large.sheets);
  const pictures = numbers(large.pictures);
  const filling = () => {
    const noise = randomBytes(Math.ceil(large.filling / 100)).toString("hex");
    return `<!--${noise}${"x".repeat(Math.max(0, large.filling - noise.length))}-->`;
  };
  const entries: [string, Buffer][] = [
    [
      "[Content_Types].xml",
      xml(
        `<Types xmlns="${OFFICE}/package/2006/content-types">` +
          '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>' +
          '<Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/>' +
          '<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>' +
          '<Override PartName="/xl/drawings/drawing1.xml" ContentType="application/vnd.openxmlformats-officedocument.drawing+xml"/>' +
          sheets
            .map(n => `<Override PartName="/xl/worksheets/sheet${n}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>`)
            .join("") +
          "</Types>",
      ),
    ],
    ["_rels/.rels", links([["officeDocument", "xl/workbook.xml"]])],
    [
      "xl/workbook.xml",
      xml(
        `<workbook xmlns="${OFFICE}/spreadsheetml/2006/main" xmlns:r="${RELS}"><sheets>` +
          sheets.map(n => `<sheet name="Large${n}" sheetId="${n}" r:id="rId${n}"/>`).join("") +
          "</sheets></workbook>",
      ),
    ],
    ["xl/_rels/workbook.xml.rels", links(sheets.map(n => ["worksheet", `worksheets/sheet${n}.xml`]))],
    ["xl/worksheets/_rels/sheet1.xml.rels", links([["drawing", "../drawings/drawing1.xml"]])],
    [
      "xl/drawings/drawing1.xml",
      xml(
        `<xdr:wsDr xmlns:xdr="${OFFICE}/drawingml/2006/spreadsheetDrawing" xmlns:a="${OFFICE}/drawingml/2006/main" xmlns:r="${RELS}">` +
          pictures
            .map(n => {
              const at = (col: number, row: number) =>
                `<xdr:col>${col}</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>${row}</xdr:row><xdr:rowOff>0</xdr:rowOff>`;
              return (
                `<xdr:twoCellAnchor><xdr:from>${at(n * 2, 2)}</xdr:from><xdr:to>${at(n * 2 + 2, 10)}</xdr:to>` +
                `<xdr:pic><xdr:nvPicPr><xdr:cNvPr id="${n + 1}" name="Picture ${n}"/><xdr:cNvPicPr/></xdr:nvPicPr>` +
                `<xdr:blipFill><a:blip r:embed="rId${n}"/><a:stretch><a:fillRect/></a:stretch></xdr:blipFill>` +
                '<xdr:spPr><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></xdr:spPr></xdr:pic><xdr:clientData/></xdr:twoCellAnchor>'
              );
            })
            .join("") +
          "</xdr:wsDr>",
      ),
    ],
    ["xl/drawings/_rels/drawing1.xml.rels", links(pictures.map(n => ["image", `../media/image${n}.png`]))],
    ...pictures.map((n): [string, Buffer] => [`xl/media/image${n}.png`, png(large.side, large.level)]),
    ...sheets.map((n): [string, Buffer] => [
      `xl/worksheets/sheet${n}.xml`,
      xml(
        `<worksheet xmlns="${OFFICE}/spreadsheetml/2006/main" xmlns:r="${RELS}"><sheetData>` +
          `<row r="1"><c r="A1"><v>${n}</v></c></row></sheetData>${n === 1 ? '<drawing r:id="rId1"/>' : ""}${filling()}</worksheet>`,
      ),
    ]),
  ];
  return { file: buildZip(entries), unpacked: entries.reduce((sum, [, data]) => sum + data.length, 0) };
}
