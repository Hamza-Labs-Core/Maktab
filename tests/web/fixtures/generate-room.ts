/**
 * A sheet to type into: column B and row 4 have a size that somebody chose, and C2 to C4
 * wrap their text.
 */
import { buildZip } from "./generate-sparse.ts";

const MAIN = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const PACKAGE = "http://schemas.openxmlformats.org/package/2006";
const RELS = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const TYPE = "application/vnd.openxmlformats-officedocument.spreadsheetml";

export function buildRoomXlsx(): Buffer {
  const part = (name: string, body: string): [string, Buffer] =>
    [name, Buffer.from('<?xml version="1.0" encoding="UTF-8" standalone="yes"?>' + body)];
  const row = (r: number, size = "") => `<row r="${r}"${size}><c r="C${r}" s="1"/></row>`;
  const plain = 'numFmtId="0" fontId="0" fillId="0" borderId="0"';
  return buildZip([
    part("[Content_Types].xml", `<Types xmlns="${PACKAGE}/content-types">` +
      '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>' +
      '<Default Extension="xml" ContentType="application/xml"/>' +
      `<Override PartName="/xl/workbook.xml" ContentType="${TYPE}.sheet.main+xml"/>` +
      `<Override PartName="/xl/styles.xml" ContentType="${TYPE}.styles+xml"/>` +
      `<Override PartName="/xl/worksheets/sheet1.xml" ContentType="${TYPE}.worksheet+xml"/></Types>`),
    part("_rels/.rels", `<Relationships xmlns="${PACKAGE}/relationships">` +
      `<Relationship Id="rId1" Type="${RELS}/officeDocument" Target="xl/workbook.xml"/></Relationships>`),
    part("xl/workbook.xml", `<workbook xmlns="${MAIN}" xmlns:r="${RELS}">` +
      '<sheets><sheet name="Room" sheetId="1" r:id="rId1"/></sheets></workbook>'),
    part("xl/_rels/workbook.xml.rels", `<Relationships xmlns="${PACKAGE}/relationships">` +
      `<Relationship Id="rId1" Type="${RELS}/worksheet" Target="worksheets/sheet1.xml"/>` +
      `<Relationship Id="rId2" Type="${RELS}/styles" Target="styles.xml"/></Relationships>`),
    part("xl/styles.xml", `<styleSheet xmlns="${MAIN}">` +
      '<fonts count="1"><font><sz val="11"/><name val="Carlito"/></font></fonts>' +
      '<fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>' +
      "<borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders>" +
      `<cellStyleXfs count="1"><xf ${plain}/></cellStyleXfs>` +
      `<cellXfs count="2"><xf ${plain} xfId="0"/>` +
      `<xf ${plain} xfId="0" applyAlignment="1"><alignment wrapText="1"/></xf></cellXfs></styleSheet>`),
    part("xl/worksheets/sheet1.xml", `<worksheet xmlns="${MAIN}">` +
      '<cols><col min="2" max="2" width="6" customWidth="1"/></cols>' +
      `<sheetData>${row(2)}${row(3)}${row(4, ' ht="21" customHeight="1"')}</sheetData></worksheet>`),
  ]);
}
