import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { deflateRawSync } from "node:zlib";
import { manifestDigest, pack } from "./office.ts";
import { loro } from "./harness.ts";
import { blank, letters, read, shift, unzip, xml } from "../../../crates/maktab-web/js/live-files.mjs";
import { Model } from "../../../crates/maktab-web/js/live-document.mjs";

const desktop="tests/web/fixtures/desktop/", audit="bench/office/results/arabic-26.8.3/audit.";
const open=(path:string)=>read(new Uint8Array(readFileSync(path)),path.split(".").pop()!);
const share=async(path:string)=>{ const doc=await open(path); return {doc,model:await Model.create(loro,crypto.randomUUID(),doc)}; };
const count=(doc:any)=>doc.nodes.reduce((n:any,{kind}:any)=>({...n,[kind]:(n[kind]??0)+1}),{});
const cells=(node:any)=>Object.entries(node.attrs).filter(([key])=>key.startsWith("c:")) as [string,string][];

// How many there are was counted with lxml and pypdfium2, not with this reader.
const samples:[string,any][]=[
  [desktop+"Loom Yard.docx",{paragraph:10,table:2,cell:13}],[desktop+"دار الخزف.docx",{paragraph:10,table:2,cell:17}],[audit+"docx",{paragraph:11,table:1,cell:4}],
  [desktop+"sales-en-light.xlsx",{sheet:1}],[desktop+"sales-ar-dark.xlsx",{sheet:1}],["tests/web/fixtures/calendar.xlsx",{sheet:1}],
  [desktop+"Tideline.pptx",{slide:6,shape:97}],[desktop+"مرافئ.pptx",{slide:6,shape:97}],["tests/web/fixtures/fields.pptx",{slide:1,shape:2}],
  [desktop+"Contract_approval.drawio",{page:1,node:9,connector:10}],[audit+"drawio",{page:1,node:6}],
  [desktop+"agreement-ar.pdf",{page:1}],[desktop+"agreement-en.pdf",{page:1}],[audit+"pdf",{page:1}],
];
test("real files of the five applications become whole shared documents",async()=>{
  for(const [path,expected] of samples) {
    const {doc,model}=await share(path);
    assert.deepEqual(count(doc),expected,path);
    assert.deepEqual(model.list().map((n:any)=>n.text),doc.nodes.map((n:any)=>n.text??""),path);
    if(doc.app==="wathaeq") assert.match(model.revision,/^[0-9a-f]{64}$/);
  }
});

test("paragraphs keep their direction and formatting, cells their formulas, shapes their places",async()=>{
  const words=(await open(desktop+"دار الخزف.docx")).nodes;
  assert.deepEqual([words[1].text,words[1].attrs.dir,words[1].attrs.style],["مبيعات الربع الثالث 2027","rtl","Heading1"]);
  assert.deepEqual(words[1].runs[0].marks,{bold:"true"});
  const [sheet]=(await open(desktop+"sales-ar-dark.xlsx")).nodes;
  assert.deepEqual([sheet.attrs.dir,sheet.attrs["c:3:4"],sheet.attrs["c:3:1"]],["rtl","=SUM(B4:D4)","48500"]);
  assert.equal(cells(sheet).length,75);
  assert.equal(cells(sheet).filter(([,v])=>v.startsWith("=")).length,15);
  const deck=(await open(desktop+"مرافئ.pptx")).nodes;
  assert.deepEqual([deck[0].attrs.size,deck[2].attrs.at,deck[2].attrs.size,deck[2].attrs.dir],["960,540","257,38","650,31.35","rtl"]);
  assert.ok(deck.filter((n:any)=>n.kind==="shape").every((n:any)=>n.attrs.at && n.attrs.size));
  const diagram=(await open(desktop+"Contract_approval.drawio")).nodes, line=diagram.find((n:any)=>n.kind==="connector");
  assert.deepEqual([diagram[1].text,diagram[1].attrs.at,diagram[1].attrs.fill],["New request\nVendor services","21,12","#ffffff"]);
  assert.ok(diagram.some((n:any)=>n.ref===line.attrs.from) && diagram.some((n:any)=>n.ref===line.attrs.to));
});

const word=(body:string,more={})=>pack({"word/document.xml":`<w:document xmlns:w="w"><w:body>${body}</w:body></w:document>`,...more});
const rels=(...links:[string,string,string][])=>`<Relationships>${links.map(([id,type,target])=>`<Relationship Id="${id}" Type="http://x/${type}" Target="${target}"/>`).join("")}</Relationships>`;

test("deleted text, comments, notes and properties of a file are never read",async()=>{
  const {nodes}=await read(word(`<w:p><w:r><w:t>kept</w:t></w:r><w:del><w:r><w:delText>SECRET</w:delText></w:r></w:del><w:ins><w:r><w:t> new</w:t></w:r></w:ins>
    <w:r><w:instrText>SECRET</w:instrText></w:r></w:p><w:sdt><w:sdtPr><w:alias w:val="SECRET"/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>control</w:t></w:r></w:p></w:sdtContent></w:sdt>`,
    {"word/comments.xml":"<c>SECRET</c>","docProps/core.xml":"<c>SECRET</c>"}),"docx");
  assert.deepEqual(nodes.map((n:any)=>n.text),["kept new","control"]);
  const deck=await read(pack({"ppt/presentation.xml":'<p:presentation><p:sldIdLst><p:sldId id="256" r:id="a"/></p:sldIdLst><p:sldSz cx="12700000" cy="6350000"/></p:presentation>',
    "ppt/_rels/presentation.xml.rels":rels(["a","slide","slides/slide1.xml"]),
    "ppt/slides/slide1.xml":`<p:sld><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr id="2" name="Title" descr="SECRET"/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:p><a:r><a:t>Hello</a:t></a:r></a:p></p:txBody></p:sp>
      <p:grpSp><p:grpSpPr><a:xfrm><a:off x="1270000" y="0"/><a:ext cx="2540000" cy="2540000"/><a:chOff x="0" y="0"/><a:chExt cx="1270000" cy="1270000"/></a:xfrm></p:grpSpPr>
      <p:sp><p:nvSpPr><p:cNvPr id="3" name="In"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm rot="5400000"><a:off x="127000" y="127000"/><a:ext cx="127000" cy="254000"/></a:xfrm></p:spPr></p:sp></p:grpSp></p:spTree></p:cSld></p:sld>`,
    "ppt/slides/_rels/slide1.xml.rels":rels(["n","notesSlide","../notesSlides/notesSlide1.xml"],["l","slideLayout","../slideLayouts/slideLayout1.xml"]),
    "ppt/slideLayouts/slideLayout1.xml":'<p:sldLayout><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="ctrTitle"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="12700" y="25400"/><a:ext cx="38100" cy="50800"/></a:xfrm></p:spPr></p:sp></p:spTree></p:cSld></p:sldLayout>',
    "ppt/notesSlides/notesSlide1.xml":"<n>SECRET</n>"}),"pptx");
  assert.ok(!JSON.stringify(deck).includes("SECRET"));
  // The place of the title comes from its layout. What is in a group is where the group puts it.
  assert.deepEqual(deck.nodes.slice(1).map((n:any)=>[n.attrs.at,n.attrs.size,n.attrs.angle]),[["1,2","3,4",undefined],["120,20","20,40","90"]]);
});

// crates/maktab-server/tests/native_review.rs holds the regional server to the same limits.
test("a cell keeps every run, however many there are",async()=>{
  const pair="<w:r><w:rPr><w:b/></w:rPr><w:t>a</w:t></w:r><w:r><w:t>b</w:t></w:r>";
  const {nodes}=await read(word("<w:tbl><w:tr><w:tc><w:p>"+pair.repeat(100000)+"</w:p></w:tc></w:tr></w:tbl>"),"docx");
  assert.equal(nodes[1].runs.length,200000);
  assert.equal(nodes[1].text,"ab".repeat(100000));
  assert.deepEqual(nodes[1].runs.slice(-2),[{text:"a",marks:{bold:"true"}},{text:"b",marks:{}}]);
});

test("the model stops at five digits of columns and rows and at 1000 units of a style",async()=>{
  const wide=(span:number)=>`<w:tbl><w:tr><w:tc><w:tcPr><w:gridSpan w:val="${span}"/></w:tcPr><w:p/></w:tc><w:tc><w:p/></w:tc></w:tr></w:tbl>`;
  const rows=(empty:number)=>`<w:tbl>${"<w:tr/>".repeat(empty)}<w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>`;
  const named=(name:string)=>`<w:p><w:pPr><w:pStyle w:val="${name}"/></w:pPr></w:p>`;
  const create=async(body:string)=>Model.create(loro,crypto.randomUUID(),await read(word(body),"docx"));
  for(const body of [wide(99999),rows(99999),named("س".repeat(1000)),named("\u{1f600}".repeat(500))]) await create(body);
  for(const body of [wide(100000),rows(100000),named("س".repeat(1001)),named("\u{1f600}".repeat(500)+"a")])
    await assert.rejects(create(body),{message:"protected"});
  await assert.rejects(create("<w:tbl><w:tr><w:tc><w:tbl/><w:p><w:r><w:rPr><w:b/></w:rPr><w:t>a</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"),{message:"invalid"});
});

test("shared formulas, dates and text that looks like a formula read as a person would type them",async()=>{
  assert.deepEqual([shift("SUM(A1:B$2)+$C3*2",1,1),shift('IF(A1="A1",Sheet2!B2,LOG10(C3))',2,0),shift("A1",-1,0)],
    ["SUM(B2:C$2)+$C4*2",'IF(A3="A1",Sheet2!B4,LOG10(C5))',"#REF!"]);
  assert.deepEqual([0,25,26,701,702].map(letters),["A","Z","AA","ZZ","AAA"]);
  const book=(sheet:string)=>read(pack({"xl/workbook.xml":'<workbook><sheets><sheet name="S" sheetId="4" r:id="a"/></sheets></workbook>',
    "xl/_rels/workbook.xml.rels":rels(["a","worksheet","worksheets/sheet1.xml"],["b","sharedStrings","sharedStrings.xml"],["c","styles","styles.xml"]),
    "xl/sharedStrings.xml":"<sst><si><r><t>two </t></r><r><t>runs</t></r><rPh><t>SECRET</t></rPh></si><si><t>=not</t></si></sst>",
    "xl/styles.xml":'<styleSheet><numFmts><numFmt numFmtId="170" formatCode="yyyy/mm/dd hh:mm"/><numFmt numFmtId="171" formatCode="0.0 &quot;days&quot;"/></numFmts><cellXfs><xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="170"/><xf numFmtId="171"/></cellXfs></styleSheet>',
    "xl/worksheets/sheet1.xml":`<worksheet><sheetData>${sheet}</sheetData></worksheet>`}),"xlsx");
  const {nodes:[{attrs}]}=await book(`<row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c><c r="C1" s="1"><v>45292</v></c><c r="D1" s="2"><v>45292.5</v></c><c r="E1" s="3"><v>2.5</v></c><c r="F1" t="b"><v>1</v></c></row>
    <row r="3"><c r="A3"><f t="shared" ref="A3:A4" si="0">B3*2</f><v>1</v></c></row><row><c><f t="shared" si="0"/><v>2</v></c></row>`);
  assert.deepEqual(attrs,{name:"S","c:0:0":"two runs","c:0:1":"'=not","c:0:2":"2024-01-01","c:0:3":"2024-01-01 12:00","c:0:4":"2.5","c:0:5":"TRUE","c:2:0":"=B3*2","c:3:0":"=B4*2"});
  const table=await read(new TextEncoder().encode('الاسم;القيمة\r\n"a;b";"say ""hi"""\r\n;3'),"csv");
  assert.deepEqual(table.nodes[0].attrs,{name:"Sheet1","c:0:0":"الاسم","c:0:1":"القيمة","c:1:0":"a;b","c:1:1":'say "hi"',"c:2:1":"3"});
});

const SHEET="application/vnd.openxmlformats-officedocument.spreadsheetml.";
/** A workbook whose formats 1 and 2 hide formulas, the second through its named style. Format 3 is unlocked. */
const guarded=(rows:string,protection='<sheetProtection sheet="1"/>',columns="",usual=0,change=(parts:Record<string,string>)=>parts)=>pack(change({
  "[Content_Types].xml":`<Types><Default Extension="rels" ContentType="r"/><Override PartName="/xl/workbook.xml" ContentType="${SHEET}sheet.main+xml"/>
    <Override PartName="/xl/styles.xml" ContentType="${SHEET}styles+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="${SHEET}worksheet+xml"/></Types>`,
  "_rels/.rels":rels(["r","officeDocument","xl/workbook.xml"]),
  "xl/workbook.xml":'<workbook><sheets><sheet name="S" sheetId="1" r:id="a"/></sheets></workbook>',
  "xl/_rels/workbook.xml.rels":rels(["a","worksheet","worksheets/sheet1.xml"],["c","styles","styles.xml"]),
  "xl/styles.xml":`<styleSheet><cellStyleXfs><xf/><xf><protection hidden="1"/></xf></cellStyleXfs><cellXfs><xf xfId="${usual}"/>
    <xf xfId="0" applyProtection="1"><protection hidden="true"/></xf><xf xfId="1"/><xf xfId="0" applyProtection="1"><protection locked="0"/></xf></cellXfs></styleSheet>`,
  "xl/worksheets/sheet1.xml":`<worksheet>${columns}<sheetData>${rows}</sheetData>${protection}</worksheet>`}));

test("a cell without a format hides its formula if its row or column does",async()=>{
  const {nativeSource,convertLocal}=await import("../../../crates/maktab-web/js/live-files.mjs");
  const row=(line:string,look="")=>`<row r="1" ${line}><c r="B1" ${look}><f>SECRET(1)</f><v>7</v></c></row>`;
  const cols=(style:number|string,min=2,max=3)=>`<cols><col min="${min}" max="${max}" width="9" style="${style}"/></cols>`;
  const protection='<sheetProtection sheet="1"/>', shown="=SECRET(1)";
  const cases:[string,string,string,string][]=[
    ["the row",row('s="1" customFormat="1"'),"","7"],["the row, without saying that it is its own",row('s="1"'),"","7"],
    ["the named style of the row",row('s="2" customFormat="1"'),"","7"],["the column",row(""),cols(1),"7"],["the last column of a range",row(""),cols(1,1,2),"7"],
    ["another column",row(""),cols(1,3,9),shown],["the row before the column",row('s="1" customFormat="1"'),cols(0),"7"],
    ["format zero of the row before the column",row('s="0" customFormat="1"'),cols(1),shown],["an open row before the column",row('s="3" customFormat="1"'),cols(1),shown],
    ["format zero of the cell before both",row('s="1" customFormat="1"','s="0"'),cols(1),shown],["the cell before both",row('s="0" customFormat="1"','s="1"'),cols(0),"7"],
  ];
  for(const [name,rows,columns,expected] of cases) {
    const bytes=guarded(rows,protection,columns), doc:any=await read(bytes,"xlsx");
    assert.equal(doc.nodes[0].attrs["c:0:1"],expected,name);
    // What is uploaded, also in a room that gets the original, and what another format gets.
    const model=await Model.create(loro,crypto.randomUUID(),doc), hidden=expected==="7";
    assert.equal(model.list()[0].attrs["c:0:1"],expected,name);
    assert.equal(JSON.stringify(doc).includes("SECRET"),!hidden,name);
    assert.equal(new TextDecoder().decode(await convertLocal(bytes,"xlsx","csv")).includes("SECRET"),!hidden,name);
    await nativeSource(bytes,"xlsx");
    // Nothing is hidden without protection.
    assert.equal((await read(guarded(rows,"",columns),"xlsx")).nodes[0].attrs["c:0:1"],shown,name);
  }
  // Jadawel gives this cell the open format of its row, and other programs the hidden format zero.
  assert.equal((await read(guarded(row('s="3" customFormat="1"'),protection,"",1),"xlsx")).nodes[0].attrs["c:0:1"],"7");
});

test("a protected workbook that leaves open what it hides is not shared",async()=>{
  const cell=(place:string,look="")=>`<c ${place} ${look}><f>SECRET(1)</f><v>7</v></c>`, protection='<sheetProtection sheet="1"/>';
  const col=(more:string)=>`<col ${more}/>`, row=`<row r="1">${cell('r="A1"')}</row>`;
  for(const [name,rows,columns] of [
    ["a format that does not exist",`<row r="1">${cell('r="A1"','s="9"')}</row>`,""],["a format that is no number",`<row r="1">${cell('r="A1"','s="x"')}</row>`,""],
    ["a row format that does not exist",`<row r="1" s="9">${cell('r="A1"')}</row>`,""],["a cell of another row",`<row r="1">${cell('r="A2"')}</row>`,""],
    ["a place that cannot be read",`<row r="1">${cell('r="$A$1"')}</row>`,""],["a row that comes twice",'<row r="1" s="1"/>'+row,""],
    ...["$C$1","c1","$C1"," C1 ","C",""].map(place=>["behind a cell at "+JSON.stringify(place),`<row r="1"><c r="${place}"><v>1</v></c>${cell("")}</row>`,`<cols>${col('min="4" max="4" style="1"')}</cols>`]),
    ["two behind a cell that nobody can place",`<row r="1"><c r="$B$1"><v>1</v></c><c><v>1</v></c>${cell("")}</row>`,`<cols>${col('min="4" max="4" style="1"')}</cols>`],
    ...["+1","0","1.0"," 1",""].map(number=>["below a row with the number "+JSON.stringify(number),`<row r="${number}"/><row>${cell("")}</row>`,""]),
    ["columns that overlap",row,`<cols>${col('min="1" max="3" style="1"')}${col('min="1" max="1" style="0"')}</cols>`],
    ["a column without an end",row,`<cols>${col('min="1" style="1"')}</cols>`],
    ...[["1","0"],["0","0"],["0","1"],["2","1"],["3","2"],["-1","1"],["1","-1"],["x","1"],["1","x"],["","1"],["1",""],["1.0","1"],["1","16385"],["16385","16385"],["1","99999999999"]]
      .map(([min,max])=>["columns from "+JSON.stringify(min)+" to "+JSON.stringify(max),row,`<cols>${col(`min="${min}" max="${max}" style="1"`)}</cols>`]),
    ["a damaged column behind a whole one",row,`<cols>${col('min="1" max="1" style="0"')}${col('min="1" max="0" style="1"')}</cols>`],
  ]) {
    await assert.rejects(read(guarded(rows,protection,columns),"xlsx"),{message:"unclear"},name);
    // Without protection there is nothing to decide.
    assert.ok(JSON.stringify((await read(guarded(rows,"",columns),"xlsx")).nodes).includes("SECRET"),name);
  }
});

test("only a formula that takes its format from a column needs columns that are in order",async()=>{
  const {inspectSource}=await import("../../../crates/maktab-web/js/live-files.mjs"), {createHash}=await import("node:crypto");
  const row=(line="",look="")=>`<row r="1" ${line}><c r="A1" ${look}><f>SECRET(1)</f><v>7</v></c></row>`, protection='<sheetProtection sheet="1"/>';
  const cols=(min:number,max:number,style=1)=>`<cols><col min="${min}" max="${max}" style="${style}"/></cols>`, damaged=cols(1,0);
  for(const [name,rows,columns,expected] of [
    ["the first column",row(),cols(1,1),"7"],["an open first column",row(),cols(1,1,0),"=SECRET(1)"],["all columns",row(),cols(1,16384),"7"],
    ["only the last column",row(),cols(16384,16384),"=SECRET(1)"],["no columns",row(),"","=SECRET(1)"],
    ["a cell with a format of its own",row("",'s="1"'),damaged,"7"],["an open cell with a format of its own",row("",'s="0"'),damaged,"=SECRET(1)"],
    ["a row with a format",row('s="1"'),damaged,"7"],["no formula",'<row r="1"><c r="A1"><v>7</v></c></row>',damaged,"7"],
  ]) assert.equal((await read(guarded(rows,protection,columns),"xlsx")).nodes[0].attrs["c:0:0"],expected,name);
  // One that was shared before this was looked at is still told from a damaged one.
  let parts:Record<string,string>={};
  const bytes=guarded(row(),protection,damaged,0,all=>parts=all), digest=manifestDigest(bytes,"xlsx",Object.keys(parts),
    {app:"jadawel",nodes:[{ref:"1",kind:"sheet",attrs:{name:"S","c:0:0":"=SECRET(1)"}}]});
  const check=(manifest:string)=>inspectSource(bytes,new Headers({"source-format":"xlsx","import-profile":"native-review",
    "source-sha256":createHash("sha256").update(bytes).digest("hex"),"manifest-digest":manifest}));
  await assert.rejects(check(digest),{message:"outdated"});
  await assert.rejects(check("0".repeat(64)),{message:"integrity"});
});

test("a cell without a place is behind the one before it, and hides its formula as its column does",async()=>{
  const row=(before:string,look="")=>`<row r="1">${before}<c ${look}><f>SECRET(1)</f><v>7</v></c></row>`, cols='<cols><col min="4" max="4" style="1"/></cols>', protection='<sheetProtection sheet="1"/>';
  const shared=async(rows:string)=>(await read(guarded(rows,protection,cols),"xlsx")).nodes[0].attrs as any;
  assert.equal((await shared(row('<c r="C1"><v>1</v></c>')))["c:0:3"],"7");
  assert.equal((await shared(row('<c r="B1"><v>1</v></c><c><v>2</v></c>')))["c:0:3"],"7");
  assert.equal((await shared(row('<c r="B1"><v>1</v></c>')))["c:0:2"],"=SECRET(1)");
  // Once a cell says clearly where it is, all is known again. And with a format of its own its place does not matter.
  assert.equal((await shared(row('<c r="$A$1"><v>1</v></c><c r="C1"><v>1</v></c>')))["c:0:3"],"7");
  assert.equal(Object.values(await shared(row('<c r="$C$1"><v>1</v></c>','s="1"'))).includes("7"),true);
  assert.ok(Object.values(await shared(row('<c r="$C$1"><v>1</v></c>','s="0"'))).includes("=SECRET(1)"));
  assert.equal((await read(guarded(row('<c r="C1"><v>1</v></c>'),'<sheetProtection sheet="0"/>'+protection,cols),"xlsx")).nodes[0].attrs["c:0:3"],"7");
});

test("a style table that the workbook does not link to hides formulas as well",async()=>{
  const {nativeSource,convertLocal}=await import("../../../crates/maktab-web/js/live-files.mjs");
  const links="xl/_rels/workbook.xml.rels", usual="xl/styles.xml", sheet=["a","worksheet","worksheets/sheet1.xml"] as [string,string,string], protection='<sheetProtection sheet="1"/>';
  const rest=(parts:Record<string,string>,name:string)=>{ const {[name]:_,...others}=parts; return others; };
  const open=`<styleSheet><cellXfs><xf/><xf/></cellXfs></styleSheet>`;
  const cases:[string,(parts:Record<string,string>)=>Record<string,string>,string][]=[
    ["as it should be",parts=>parts,"7"],
    ["no link",parts=>({...parts,[links]:rels(sheet)}),"7"],
    ["no link, and other letters in its name",parts=>({...rest(parts,usual),"xl/Styles.XML":parts[usual],[links]:rels(sheet)}),"7"],
    ["a link with other letters",parts=>({...parts,[links]:rels(sheet,["c","styles","Styles.xml"])}),"7"],
    ["another name",parts=>({...rest(parts,usual),"xl/looks.xml":parts[usual],[links]:rels(sheet,["c","styles","looks.xml"])}),"7"],
    ["a link to an open one, and a hiding one under the usual name",parts=>({...parts,"xl/looks.xml":open,[links]:rels(sheet,["c","styles","looks.xml"])}),"unclear"],
    ["two links",parts=>({...parts,"xl/looks.xml":open,[links]:rels(sheet,["c","styles","styles.xml"],["d","styles","looks.xml"])}),"unclear"],
    ["a link that leads nowhere",parts=>({...rest(parts,usual),[links]:rels(sheet,["c","styles","looks.xml"])}),"unclear"],
    ["none at all",parts=>({...rest(parts,usual),[links]:rels(sheet)}),"=SECRET(1)"],
  ];
  for(const [name,change,expected] of cases) {
    // Format zero hides formulas here, through its named style.
    const row='<row r="1"><c r="A1"><f>SECRET(1)</f><v>7</v></c></row>', bytes=guarded(row,protection,"",1,change);
    if(expected==="unclear") {
      await assert.rejects(read(bytes,"xlsx"),{message:"unclear"},name);
      await assert.rejects(convertLocal(bytes,"xlsx","csv"),{message:"unclear"},name);
    } else assert.equal((await read(bytes,"xlsx")).nodes[0].attrs["c:0:0"],expected,name);
    assert.equal((await read(guarded(row,"","",1,change),"xlsx")).nodes[0].attrs["c:0:0"],"=SECRET(1)",name);
  }
  // Also for what is uploaded, and for a cell that names its format.
  const bytes=guarded('<row r="1"><c r="A1" s="1"><f>SECRET(1)</f><v>7</v></c></row>',protection,"",0,parts=>({...parts,[links]:rels(sheet)}));
  await nativeSource(bytes,"xlsx");
  assert.equal((await read(bytes,"xlsx")).nodes[0].attrs["c:0:0"],"7");
});

test("formulas that a protected sheet hides are shared as their results",async()=>{
  const rows=`<row r="1"><c r="A1" s="1"><f>SECRET(1)</f><v>7</v></c><c r="B1" s="2"><f>SECRET(2)</f><v>8</v></c><c r="C1"><f>OPEN(3)</f><v>9</v></c>
      <c r="D1" s="1" t="str"><f>SECRET(4)</f><v>=1+1</v></c><c r="E1" s="1" t="str"><f>SECRET(5)</f><v></v></c><c r="F1" s="1" t="b"><f>SECRET(6)</f><v>1</v></c>
      <c r="G1" s="1" t="e"><f>SECRET(7)</f><v>#DIV/0!</v></c><c r="H1" s="1"><v>5</v></c></row>
    <row r="2"><c r="A2" s="1"><f t="shared" ref="A2:C2" si="0">B9*2</f><v>1</v></c><c r="B2"><f t="shared" si="0"/><v>2</v></c><c r="C2" s="1"><f t="shared" si="0"/><v>3</v></c></row>
    <row r="3"><c r="A3" s="1"><f t="array" ref="A3:B3">SECRET(8)</f><v>4</v></c><c r="B3" s="1"><v>6</v></c><c r="C3"><f t="array" ref="C3">OPEN(9)</f><v>1</v></c></row>`;
  const doc:any=await read(guarded(rows),"xlsx");
  // A shared formula still reaches a cell that does not hide it.
  assert.deepEqual(doc.nodes[0].attrs,{name:"S","c:0:0":"7","c:0:1":"8","c:0:2":"=OPEN(3)","c:0:3":"'=1+1","c:0:5":"TRUE","c:0:6":"#DIV/0!","c:0:7":"5",
    "c:1:0":"1","c:1:1":"=C9*2","c:1:2":"3","c:2:0":"4","c:2:1":"6","c:2:2":"=OPEN(9)"});
  assert.doesNotMatch(JSON.stringify(doc)+JSON.stringify({...doc}),/SECRET|B9|D9/);
  const {convertLocal}=await import("../../../crates/maktab-web/js/live-files.mjs");
  assert.doesNotMatch(new TextDecoder().decode(await convertLocal(guarded(rows),"xlsx","csv")),/SECRET|B9|D9/);
  // Hiding means nothing until the sheet is protected.
  for(const protection of ["",'<sheetProtection sheet="0"/>',"<sheetProtection/>"]) {
    const {attrs}=(await read(guarded(rows,protection),"xlsx")).nodes[0] as any;
    assert.deepEqual([attrs["c:0:0"],attrs["c:0:1"],attrs["c:0:3"],attrs["c:1:2"],attrs["c:2:0"]],["=SECRET(1)","=SECRET(2)","=SECRET(4)","=D9*2","=SECRET(8)"]);
  }
});

test("a hidden formula without a saved result stops the import, also of an original",async()=>{
  const {nativeSource}=await import("../../../crates/maktab-web/js/live-files.mjs");
  for(const empty of ["","<v/>","<v></v>"]) {
    const bytes=guarded(`<row r="1"><c r="A1" s="1"><f>SECRET(1)</f>${empty}</c></row>`);
    await assert.rejects(read(bytes,"xlsx"),{message:"hidden"});
    await assert.rejects(nativeSource(bytes,"xlsx"),{message:"hidden"});
    const open=guarded(`<row r="1"><c r="A1"><f>OPEN(1)</f>${empty}</c></row>`);
    assert.equal((await read(open,"xlsx")).nodes[0].attrs["c:0:0"],"=OPEN(1)");
  }
});

test("an empty text is a saved result only if the workbook says so",async()=>{
  const cell=(kind:string,result:string,look=1)=>guarded(`<row r="1"><c r="A1" s="${look}" t="${kind}"><f>SECRET(1)</f>${result}</c><c r="B1"><v>5</v></c></row>`);
  for(const [kind,result] of [["str","<v></v>"],["str","<v/>"],["inlineStr","<is><t></t></is>"],["inlineStr","<is/>"]])
    assert.deepEqual((await read(cell(kind,result),"xlsx")).nodes[0].attrs,{name:"S","c:0:1":"5"},kind+result);
  assert.equal((await read(cell("inlineStr","<is><t>=x</t></is>"),"xlsx")).nodes[0].attrs["c:0:0"],"'=x");
  for(const [kind,result] of [["str",""],["inlineStr",""],["inlineStr","<v></v>"],["b",""],["b","<v/>"],["e",""],["n",""],["s",""],["s","<v/>"],["s","<v>7</v>"]]) {
    await assert.rejects(read(cell(kind,result),"xlsx"),{message:"hidden"},kind+result);
    // A formula that everybody may see needs no result.
    assert.equal((await read(cell(kind,result,0),"xlsx")).nodes[0].attrs["c:0:0"],"=SECRET(1)",kind+result);
  }
});

test("an original that was shared under older rules leads to a clean copy, a damaged one does not",async()=>{
  const {inspectSource,nativeSource,exportNative}=await import("../../../crates/maktab-web/js/live-files.mjs");
  const row=(look:number,result="<v>7</v>")=>guarded(`<row r="1"><c r="A1" s="${look}"><f>SECRET(1)</f>${result}</c></row>`);
  // The older rules shared the formula. This is the digest that they gave.
  const parts=["[Content_Types].xml","_rels/.rels","xl/workbook.xml","xl/_rels/workbook.xml.rels","xl/styles.xml","xl/worksheets/sheet1.xml"];
  const earlier=(bytes:Uint8Array,formula="SECRET(1)")=>manifestDigest(bytes,"xlsx",parts,{app:"jadawel",nodes:[{ref:"1",kind:"sheet",attrs:{name:"S","c:0:0":"="+formula}}]});
  const old=earlier(row(1)), forged="0".repeat(64), {headers}=await nativeSource(row(1),"xlsx"), given=(more:object)=>new Headers({...headers,...more});
  assert.equal((await inspectSource(row(1),given({}))).doc.nodes[0].attrs["c:0:0"],"7");
  await assert.rejects(inspectSource(row(1),given({"manifest-digest":old})),{message:"outdated"});
  // A hidden formula does not explain any other digest, not even one that is almost right.
  for(const digest of [forged,earlier(row(1),"SECRET(2)"),earlier(row(2)),old.slice(0,-1)+(old.endsWith("0")?"1":"0")])
    await assert.rejects(inspectSource(row(1),given({"manifest-digest":digest})),{message:"integrity"});
  await assert.rejects(inspectSource(row(1),given({"source-sha256":forged})),{message:"integrity"});
  await assert.rejects(inspectSource(row(2),given({})),{message:"integrity"});
  // Nothing is hidden here, so the rules cannot explain the difference.
  const open=row(0), plain=new Headers((await nativeSource(open,"xlsx")).headers);
  // The rules agree about a workbook that hides nothing.
  assert.equal(plain.get("manifest-digest"),earlier(open));
  plain.set("manifest-digest",forged);
  await assert.rejects(inspectSource(open,plain),{message:"integrity"});
  // Under the older rules a missing result did not stop anybody.
  const bare=row(1,""), {createHash}=await import("node:crypto");
  const sha=createHash("sha256").update(bare).digest("hex");
  await assert.rejects(inspectSource(bare,given({"source-sha256":sha,"manifest-digest":earlier(bare)})),{message:"outdated"});
  await assert.rejects(inspectSource(bare,given({"source-sha256":sha,"manifest-digest":forged})),{message:"integrity"});
  const view={app:"jadawel",list:()=>[{id:"1",kind:"sheet",attrs:{name:"S","c:0:0":"=SECRET(1)"}}]};
  await assert.rejects(exportNative(view,"xlsx",{profile:"preserve",source:async()=>new Response(row(1),{headers:{...headers,"manifest-digest":old}})}),{message:"outdated"});
  await assert.rejects(exportNative(view,"xlsx",{profile:"preserve",source:async()=>new Response(row(1),{headers:{...headers,"manifest-digest":forged}})}),{message:"integrity"});
});

test("a saved original must still have its hidden formulas, whatever their new results",async()=>{
  const {verifyNative}=await import("../../../crates/maktab-web/js/live-files.mjs");
  const book=(input:number,cell:string)=>guarded(`<row r="1"><c r="A1" s="3"><v>${input}</v></c>${cell}</row>`);
  const kept=(result:number)=>`<c r="B1" s="1"><f>A1*3</f><v>${result}</v></c>`;
  const before:any=await read(book(2,kept(6)),"xlsx"), list=structuredClone(before.nodes);
  list[0].attrs["c:0:0"]="5";
  await verifyNative(book(5,kept(15)),"xlsx",list,before.hidden);
  for(const cell of ["",'<c r="B1" s="1"><v>6</v></c>','<c r="B1"><f>A1*3</f><v>15</v></c>','<c r="B1" s="1"><f>A1*4</f><v>20</v></c>'])
    await assert.rejects(verifyNative(book(5,cell),"xlsx",list,before.hidden),{message:"changed"});
  await assert.rejects(verifyNative(book(4,kept(12)),"xlsx",list,before.hidden),{message:"changed"});
});

test("compressed diagrams, damaged and unknown files, and empty documents",async()=>{
  const model='<mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/><UserObject id="u" label="&lt;b&gt;A&lt;/b&gt;&lt;br&gt;ب"><mxCell vertex="1" parent="1" style="ellipse;html=1;"><mxGeometry x="5" y="6" width="7" height="8"/></mxCell></UserObject>'+
    '<mxCell id="k" vertex="1" parent="u"><mxGeometry x="1" y="1" width="2" height="2"/></mxCell><mxCell id="e" edge="1" parent="1" source="u"><mxGeometry><mxPoint x="50" y="60" as="targetPoint"/></mxGeometry></mxCell>'+
    '<mxCell id="t" value="on the line" vertex="1" parent="e"><mxGeometry relative="1"/></mxCell></root></mxGraphModel>';
  const packed=deflateRawSync(Buffer.from(encodeURIComponent(model))).toString("base64");
  const {nodes}=await read(new TextEncoder().encode(`<mxfile><diagram name="P">${packed}</diagram></mxfile>`),"drawio");
  assert.deepEqual(nodes.slice(1).map((n:any)=>[n.kind,n.text,n.attrs.at??n.attrs.to]),[["node","A\nب","5,6"],["node","","6,7"],["connector","on the line","50,60"]]);
  for(const [bytes,ending] of [[new Uint8Array(50),"docx"],[word("<w:p>"),"docx"],[new TextEncoder().encode("%PDF-1.4"),"pdf"]] as [Uint8Array,string][])
    await assert.rejects(read(bytes,ending),{message:"unreadable"});
  await assert.rejects(read(new Uint8Array(),"svg"),{message:"unsupported"});
  // A part that unpacks to far more than it should is stopped, not kept.
  const bomb=unzip(pack({a:"0".repeat(6e7)}));
  for(let i=0;i<6;i++) await bomb.text("a");
  await assert.rejects(bomb.text("a"),{message:"too_large"});
  assert.throws(()=>xml("<a><b></a></b>"));
  assert.equal(xml('<!DOCTYPE a [<!ENTITY x "SECRET">]><a>&x;&#65;</a>').words,"&x;A");
  for(const app of ["nosos","jadawel","shara2e7","rosoom"]) await Model.create(loro,crypto.randomUUID(),blank(app));
});

const encode=(s:string)=>new TextEncoder().encode(s);
async function saved(doc:any,format:string) {
  const { exportFile }=await import("../../../crates/maktab-web/js/live-files.mjs");
  const view=await Model.create(loro,crypto.randomUUID(),doc);
  const bytes=exportFile(view,[],format);
  if(["odt","ods","odp"].includes(format)) {
    assert.equal(new DataView(bytes.buffer,bytes.byteOffset).getUint16(8,true),0);
    assert.equal(new TextDecoder().decode(bytes.slice(30,38)),"mimetype");
    assert.match(await unzip(bytes).text("META-INF/manifest.xml"),/content.xml/);
  }
  return bytes;
}
test("Markdown headings, lists, Arabic and emphasis survive editing and ODT export",async()=>{
  const doc=await read(encode("# عنوان\n- **bold** and *italic*"),"md");
  assert.equal(doc.nodes[0].attrs.style,"Heading1");
  assert.equal(doc.nodes[0].attrs.dir,"rtl");
  assert.equal(doc.nodes[1].attrs.list,"0");
  assert.equal(doc.nodes[1].runs[0].marks.bold,"true");
  assert.equal(doc.nodes[1].runs.at(-1).marks.italic,"true");
  for(const ext of ["md","odt"]) {
    const copy=await read(await saved(doc,ext),ext);
    assert.deepEqual(copy.nodes.map((n:any)=>n.text),["عنوان","bold and italic"]);
    assert.equal(copy.nodes[1].runs[0].marks.bold,"true");
  }
});
const odf=(body:string)=>pack({"content.xml":`<office:document-content><office:body>${body}</office:body></office:document-content>`});
test("OpenFormula, repeated cells and TSV use the live grid with bounded expansion",async()=>{
  const sheet=(repeat:string)=>odf(`<office:spreadsheet><table:table table:name="Data"><table:table-row>
    <table:table-cell office:value="2" table:number-columns-repeated="${repeat}"/>
    <table:table-cell table:formula="of:=SUM([.A1:.B1])"/></table:table-row></table:table></office:spreadsheet>`);
  const doc=await read(sheet("2"),"ods");
  assert.equal(doc.nodes[0].attrs["c:0:2"],"=SUM(A1:B1)");
  await assert.rejects(read(sheet("1000000000"),"ods"),{message:"too_large"});
  for(const ext of ["ods","csv","tsv"]) assert.deepEqual(cells((await read(await saved(doc,ext),ext)).nodes[0]),cells(doc.nodes[0]));
  assert.equal((await read(encode('"a,b,c"\tz'),"tsv")).nodes[0].attrs["c:0:1"],"z");
});
test("OpenDocument sheets keep hidden formulas to themselves too",async()=>{
  const style=(name:string,more:string,lock="")=>`<style:style style:name="${name}" style:family="table-cell" ${more}>${lock && `<style:table-cell-properties style:cell-protect="${lock}"/>`}</style:style>`;
  const book=(cells:string,locked="true")=>pack({
    "styles.xml":`<office:document-styles><office:styles>${style("Secret","","protected formula-hidden")}</office:styles></office:document-styles>`,
    "content.xml":`<office:document-content><office:automatic-styles>${style("own","","hidden-and-protected")}${style("child",'style:parent-style-name="Secret"')}${style("open",'style:parent-style-name="Secret"',"protected")}</office:automatic-styles>
      <office:body><office:spreadsheet><table:table table:name="S" table:protected="${locked}"><table:table-column table:number-columns-repeated="4"/><table:table-column table:default-cell-style-name="own"/>
      <table:table-row>${cells}</table:table-row></table:table></office:spreadsheet></office:body></office:document-content>`});
  const cell=(look:string,formula:string,result:string,text="")=>`<table:table-cell ${look} table:formula="of:=${formula}" ${result}>${text && `<text:p>${text}</text:p>`}</table:table-cell>`;
  const number='office:value-type="float" office:value="7"', words='office:value-type="string"';
  const cells=cell('table:style-name="child" table:number-columns-repeated="2"',"SECRET([.A9])",number)+cell('table:style-name="open"',"OPEN([.A9])",number)+
    cell('table:style-name="own"',"SECRET(1)",words,"=1+1")+cell("","SECRET(2)",words+' office:string-value=""',"#DIV/0!")+cell("","OPEN(2)",number);
  const {nodes}=await read(book(cells),"ods");
  assert.deepEqual(nodes[0].attrs,{name:"S","c:0:0":"7","c:0:1":"7","c:0:2":"=OPEN(A9)","c:0:3":"'=1+1","c:0:4":"#DIV/0!","c:0:5":"=OPEN(2)"});
  assert.equal((await read(book(cells,"false"),"ods")).nodes[0].attrs["c:0:1"],"=SECRET(B9)");
  await assert.rejects(read(book(cell('table:style-name="own"',"SECRET(1)","")),"ods"),{message:"hidden"});
});
/** A protected sheet as a program may write it that calls the namespaces of OpenDocument something else. */
const foreign=(rows:string,columns="",more="")=>{
  const urn="urn:oasis:names:tc:opendocument:xmlns:", bound=`xmlns:o="${urn}office:1.0" xmlns:t="${urn}table:1.0" xmlns:s="${urn}style:1.0" xmlns:x="${urn}text:1.0" xmlns:f="${urn}of:1.2"`;
  return pack({
    "styles.xml":`<o:document-styles ${bound}><o:styles><s:style s:name="Secret" s:family="table-cell"><s:table-cell-properties s:cell-protect="hidden-and-protected"/></s:style></o:styles></o:document-styles>`,
    "content.xml":`<o:document-content ${bound} ${more}><o:automatic-styles><s:style s:name="child" s:family="table-cell" s:parent-style-name="Secret"/></o:automatic-styles>
      <o:body><o:spreadsheet><t:table t:name="S" t:protected="true">${columns}${rows}</t:table></o:spreadsheet></o:body></o:document-content>`});
};
test("other prefixes for the namespaces of OpenDocument hide the same formulas",async()=>{
  const rows=`<t:table-row><t:table-cell t:style-name="child" t:formula="f:=SECRET([.A9])" o:value-type="float" o:value="7"/><t:table-cell t:formula="f:=OPEN([.A9])" o:value-type="float" o:value="8"/></t:table-row>`;
  assert.deepEqual((await read(foreign(rows),"ods")).nodes[0].attrs,{name:"S","c:0:0":"7","c:0:1":"=OPEN(A9)"});
  // The usual prefix can belong to somebody else, and a prefix can be bound where it is used.
  const own=rows.replace("<t:table-cell ",'<q:table-cell xmlns:q="urn:oasis:names:tc:opendocument:xmlns:table:1.0" ').replace('t:style-name="child"','q:style-name="child" table:style-name="open"');
  assert.equal((await read(foreign(own,"",'xmlns:table="urn:example:other"'),"ods")).nodes[0].attrs["c:0:0"],"7");
  // Two prefixes for one namespace cannot give the same attribute twice.
  const twice=rows.replace('t:style-name="child"','t:style-name="child" u:style-name="open"');
  await assert.rejects(read(foreign(twice,"",'xmlns:u="urn:oasis:names:tc:opendocument:xmlns:table:1.0"'),"ods"),{message:"unreadable"});
});
test("a repeated cell hides its formula only in the columns that hide it",async()=>{
  const columns='<t:table-column t:number-columns-repeated="2"/><t:table-column t:default-cell-style-name="child"/><t:table-column t:number-columns-repeated="100"/>';
  const row=(cols:number,rows=1,result='o:value-type="float" o:value="7"')=>`<t:table-row t:number-rows-repeated="${rows}"><t:table-cell t:number-columns-repeated="${cols}" t:formula="f:=[.A9]*2" ${result}/></t:table-row>`;
  const sheet=async(rows:string)=>(await read(foreign(rows,columns),"ods")).nodes[0].attrs;
  assert.deepEqual(await sheet(row(4,2)),{name:"S","c:0:0":"=A9*2","c:0:1":"=B9*2","c:0:2":"7","c:0:3":"=D9*2","c:1:0":"=A10*2","c:1:1":"=B10*2","c:1:2":"7","c:1:3":"=D10*2"});
  // Only a hidden formula needs a result.
  assert.deepEqual(await sheet(row(2,1,"")),{name:"S","c:0:0":"=A9*2","c:0:1":"=B9*2"});
  for(const result of ["",'o:value-type="float"','o:value-type="string"']) await assert.rejects(sheet(row(3,1,result)),{message:"hidden"});
  // An empty result fills no cell and counts as none. 50,000 rows of two cells are the most there can be.
  const empty='o:value-type="string" o:string-value=""', full=await sheet(row(3,50000,empty));
  assert.equal(Object.keys(full).length,100001);
  assert.deepEqual([full["c:49999:1"],full["c:49999:2"]],["=B50008*2",undefined]);
  await assert.rejects(sheet(row(3,50001,empty)),{message:"too_large"});
  await assert.rejects(sheet(row(3,50000)),{message:"too_large"});
  // The row speaks before the columns do.
  assert.equal((await sheet(row(1).replace("<t:table-row ",'<t:table-row t:default-cell-style-name="child" ')))["c:0:0"],"7");
});
test("rows in groups and headings of a sheet keep their places and hide their formulas",async()=>{
  const row=(value:string,rows=1)=>`<t:table-row t:number-rows-repeated="${rows}"><t:table-cell o:value-type="float" o:value="${value}"/></t:table-row>`;
  const secret='<t:table-row><t:table-cell t:style-name="child" t:formula="f:=SECRET([.A9])" o:value-type="float" o:value="7"/><t:table-cell t:formula="f:=OPEN([.A9])" o:value-type="float" o:value="8"/></t:table-row>';
  const rows=`<t:table-header-rows>${row("1")}</t:table-header-rows><t:table-row-group>${row("2",2)}<t:table-row-group t:display="false"><t:table-rows>${secret}</t:table-rows></t:table-row-group></t:table-row-group>${row("3")}`;
  assert.deepEqual((await read(foreign(rows),"ods")).nodes[0].attrs,{name:"S","c:0:0":"1","c:1:0":"2","c:2:0":"2","c:3:0":"7","c:3:1":"=OPEN(A9)","c:4:0":"3"});
  // The limits count these rows like all others.
  await assert.rejects(read(foreign(`<t:table-row-group>${row("1",50001)}</t:table-row-group><t:table-row-group>${row("1",50000)}</t:table-row-group>`),"ods"),{message:"too_large"});
  await assert.rejects(read(foreign(`<t:table-row-group>${row("",1048576)}</t:table-row-group>${row("1")}`),"ods"),{message:"too_large"});
});
test("times without words are shown as times, also as the result of a hidden formula",async()=>{
  const times=[["PT01H02M03S","01:02:03"],["PT1H30M00S","01:30"],["P1DT2H","26:00"],["PT90M","01:30"],["-PT05M","-00:05"],["PT00H00M01.50S","00:00:01.5"],["PT0S","00:00"],["P1Y","P1Y"]];
  for(const [value,shown] of times) for(const secret of ["",'t:style-name="child" t:formula="f:=SECRET()"']) {
    const row=(words="")=>`<t:table-row><t:table-cell ${secret} o:value-type="time" o:time-value="${value}">${words}</t:table-cell></t:table-row>`;
    assert.equal((await read(foreign(row()),"ods")).nodes[0].attrs["c:0:0"],shown,value);
    assert.equal((await read(foreign(row("<x:p>noon</x:p>")),"ods")).nodes[0].attrs["c:0:0"],"noon");
  }
  const bare='<t:table-row><t:table-cell t:style-name="child" t:formula="f:=SECRET()" o:value-type="time"/></t:table-row>';
  await assert.rejects(read(foreign(bare),"ods"),{message:"hidden"});
});
test("only another format removes hidden formulas from a local copy",async()=>{
  const {convertLocal}=await import("../../../crates/maktab-web/js/live-files.mjs");
  const book=foreign('<t:table-row><t:table-cell t:style-name="child" t:formula="f:=SECRET()" o:value-type="float" o:value="7"/></t:table-row>');
  assert.deepEqual(await convertLocal(book,"ods","ods"),book);
  for(const ext of ["csv","tsv"]) assert.match(new TextDecoder().decode(await convertLocal(book,"ods",ext)),/^"?7"?$/);
});
test("ODF slides and drawings retain text, geometry and connector references",async()=>{
  const page='<draw:page draw:name="First"><draw:frame draw:id="a" svg:x="1in" svg:y="2pt" svg:width="40pt" svg:height="30pt"><draw:text-box><text:p>A &amp; B</text:p></draw:text-box></draw:frame><draw:rect draw:id="b"/><draw:connector draw:start-shape="a" draw:end-shape="b"><text:p>link</text:p></draw:connector></draw:page>';
  const deck=await read(odf('<office:presentation>'+page+'</office:presentation>'),"odp");
  assert.equal(deck.nodes[1].attrs.at,"72,2");
  assert.equal((await read(await saved(deck,"odp"),"odp")).nodes[1].text,"A & B");
  const diagram=await read(odf('<office:drawing>'+page+'</office:drawing>'),"odg");
  assert.equal(diagram.nodes[3].attrs.to,diagram.nodes[2].ref);
  for(const ext of ["drawio","svg"]) {
    const copy=await read(await saved(diagram,ext),ext);
    assert.ok(copy.nodes.some((n:any)=>n.text==="A & B"));
    assert.ok(copy.nodes.some((n:any)=>n.kind==="connector"));
  }
});
test("PDF notes export as escaped XFDF and readable Markdown",async()=>{
  const pdf=await open(desktop+"agreement-en.pdf");
  pdf.nodes.push({kind:"note",ref:"note",parent:"1",attrs:{at:"10,10"},text:"A & <B>"});
  assert.match(new TextDecoder().decode(await saved(pdf,"xfdf")),/A &amp; &lt;B&gt;/);
  assert.match(new TextDecoder().decode(await saved(pdf,"md")),/A & <B>/);
});

test("new recovery formats keep their worker and suffix",async()=>{
  const {unpack}=await import("../../../crates/maktab-web/js/recovery.mjs");
  for(const [format,app] of Object.entries({md:"nosos",tsv:"jadawel",odg:"rosoom",fodg:"rosoom",xfdf:"wathaeq"})) {
    const bundle=encode(JSON.stringify({version:2,format,originalBytes:1,acknowledged:0,pending:0})+"\nx");
    const doc=unpack(bundle);
    assert.deepEqual([doc.ext,doc.app,doc.original[0]],[format,app,120]);
  }
});

test("a local conversion preserves Arabic without uploading or starting a room",async()=>{
  const {convertLocal}=await import("../../../crates/maktab-web/js/live-files.mjs");
  const bytes=await convertLocal(encode("# فقرة"),"md","odt");
  const parsed=await read(bytes,"odt");
  assert.equal(parsed.nodes[0].text,"فقرة");
  assert.equal(parsed.nodes[0].attrs.style,"Heading1");
  await assert.rejects(convertLocal(encode("# title"),"md","ods"));
});

test("SVG round trip keeps a labelled box as one editable item",async()=>{
  const input=await read(encode('<svg><rect width="35" height="24" aria-label="canary"/></svg>'),"svg");
  const output=await read(await saved(input,"svg"),"svg");
  assert.equal(output.nodes.length,2);
  assert.equal(output.nodes[1].text,"canary");
});

test("JSON keeps thread anchors and replies, clean copies never read the original",async()=>{
  const {exportFile,exportNative}=await import("../../../crates/maktab-web/js/live-files.mjs");
  const {model}=await share(desktop+"Loom Yard.docx");
  const threads=[{id:"t",anchor:{target:model.list()[0].id,start:0,end:1},replies:[{text:"PRIVATE"}]}];
  assert.deepEqual((await read(exportFile(model,threads,"json"),"json")).threads,threads);
  let asked=false;
  const clean=exportFile(model,threads,"json","clean-copy");
  assert.doesNotMatch(new TextDecoder().decode(clean),/PRIVATE/);
  await assert.rejects(exportNative(model,"docx",{profile:"clean-copy",source:()=>{asked=true;}}));
  assert.equal(asked,false);
});

test("preserve verifies both digests before reusing unchanged native bytes",async()=>{
  const {nativeSource,exportNative}=await import("../../../crates/maktab-web/js/live-files.mjs");
  for(const file of ["Loom Yard.docx","sales-en-light.xlsx","Tideline.pptx","agreement-en.pdf"]) {
    const ext=file.split(".").pop()!, bytes=new Uint8Array(readFileSync(desktop+file));
    const {model}=await share(desktop+file), {headers}=await nativeSource(bytes,ext);
    const save=(body=bytes,meta=headers)=>exportNative(model,ext,{profile:"preserve",source:async()=>new Response(body,{headers:meta})});
    assert.deepEqual(await save(),bytes);
    await assert.rejects(save(bytes.slice(1)),/integrity/);
    await assert.rejects(save(bytes,{...headers,"manifest-digest":"f".repeat(64)}),/integrity/);
  }
});

test("native validation rejects renamed files, bad relationships and stale content",async()=>{
  const {verifyNative}=await import("../../../crates/maktab-web/js/live-files.mjs");
  const {model}=await share(desktop+"Loom Yard.docx");
  const good=new Uint8Array(readFileSync(desktop+"Loom Yard.docx"));
  await verifyNative(good,"docx",model.list());
  for(const bad of [encode("{}"),await saved(blank("nosos"),"odt"),word("<w:p/>"),
    word("<w:p/>",{"[Content_Types].xml":await unzip(good).text("[Content_Types].xml"),"_rels/.rels":rels(["id","officeDocument","missing.xml"])})])
    await assert.rejects(verifyNative(bad,"docx",model.list()));
  const nodes=structuredClone(model.list());
  nodes[0].text="another revision";
  await assert.rejects(verifyNative(good,"docx",nodes));
});

test("PDF export requires a verified original, even with no annotations",async()=>{
  const {exportNative}=await import("../../../crates/maktab-web/js/live-files.mjs");
  const {model}=await share(desktop+"agreement-en.pdf");
  let requested=false;
  await assert.rejects(exportNative(model,"pdf",{profile:"clean-copy",source:()=>{requested=true;}}),{message:"unsupported"});
  assert.equal(requested,false);
  for(const profile of ["preserve","preserve-source"]) {
    await assert.rejects(exportNative(model,"pdf",{profile}),{message:"unsupported"});
    await assert.rejects(exportNative(model,"pdf",{profile,source:async()=>new Response(null,{status:404})}),{message:"unsupported"});
  }
});

test("inventory and visible content share one inflation budget",async()=>{
  const {inspectSource,nativeSource}=await import("../../../crates/maktab-web/js/live-files.mjs");
  const parts={
    "[Content_Types].xml":'<Types><Default Extension="rels"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>',
    "_rels/.rels":rels(["r","officeDocument","word/document.xml"]),
    "word/document.xml":"<document><body><p><r><t>"+"A".repeat(500)+"</t></r></p></body></document>",
  };
  const bytes=pack(parts), headers=new Headers((await nativeSource(bytes,"docx")).headers);
  const size=Object.values(parts).join("").length;
  await assert.rejects(inspectSource(bytes,headers,size-1),{message:"too_large"});
  assert.equal((await inspectSource(bytes,headers,size)).doc.nodes[0].text.length,500);
});

test("a workbook is checked by the current and the older rules within one inflation budget",async()=>{
  const {inspectSource}=await import("../../../crates/maktab-web/js/live-files.mjs"), {createHash}=await import("node:crypto");
  const row=(look:string,result="<v>7</v>")=>`<row r="1"><c r="A1" s="${look}"><f>SECRET(1)</f>${result}</c></row>`;
  const second=(parts:Record<string,string>)=>({...parts,
    "[Content_Types].xml":parts["[Content_Types].xml"].replace("</Types>",`<Override PartName="/xl/worksheets/sheet2.xml" ContentType="${SHEET}worksheet+xml"/></Types>`),
    "xl/workbook.xml":'<workbook><sheets><sheet name="S" sheetId="1" r:id="a"/><sheet name="T" sheetId="2" r:id="b"/></sheets></workbook>',
    "xl/_rels/workbook.xml.rels":rels(["a","worksheet","worksheets/sheet1.xml"],["b","worksheet","worksheets/sheet2.xml"],["c","styles","styles.xml"]),
    "xl/worksheets/sheet2.xml":`<worksheet><sheetData><row r="1"><c r="A1"><v>${"5".repeat(3000)}</v></c></row></sheetData></worksheet>`});
  const extra={ref:"2",kind:"sheet",attrs:{name:"T","c:0:0":"5".repeat(3000)}};
  for(const [name,rows,change,more,now] of [
    ["a hidden formula",row("1"),(parts:any)=>parts,[],"7"],
    ["a hidden formula without a result",row("1",""),(parts:any)=>parts,[],"hidden"],
    // The first look ends at the first sheet, and the older rules also need the second one.
    ["a format that does not exist, and another sheet behind it",row("9"),second,[extra],"unclear"],
  ] as [string,string,(parts:any)=>Record<string,string>,object[],string][]) {
    let parts:Record<string,string>={};
    const bytes=guarded(rows,undefined,"",0,all=>parts=change(all)), size=Object.values(parts).join("").length;
    const digest=(formula:string,others=more)=>manifestDigest(bytes,"xlsx",Object.keys(parts),{app:"jadawel",nodes:[{ref:"1",kind:"sheet",attrs:{name:"S","c:0:0":formula}},...others]});
    const check=(manifest:string,most:number)=>inspectSource(bytes,new Headers({"source-format":"xlsx","import-profile":"native-review",
      "source-sha256":createHash("sha256").update(bytes).digest("hex"),"manifest-digest":manifest}),most);
    const old=digest("=SECRET(1)");
    // Each part once is all that it takes.
    await assert.rejects(check(old,size),{message:"outdated"},name);
    await assert.rejects(check("0".repeat(64),size),{message:"integrity"},name);
    await assert.rejects(check(old,size-1),{message:"too_large"},name);
    if(now==="7") assert.equal((await check(digest("7"),size)).doc.nodes[0].attrs["c:0:0"],"7");
  }
});

test("a rebuilt Word table with no cells has valid XML before and after text",async()=>{
  const {emptyWord}=await import("../../../crates/maktab-web/js/live-files.mjs");
  const table={kind:"table",attrs:{}}, paragraph={kind:"paragraph",attrs:{}};
  const bytes=emptyWord([table,paragraph,table]);
  const body=xml(await unzip(bytes).text("word/document.xml")).one("body");
  assert.equal(body.all("p").length,1);
  for(const child of body.all("tbl")) {
    assert.ok(child.one("tblPr") && child.one("tblGrid","gridCol") && child.one("tr","tc","p"));
  }
});

test("scene fields have canonical f32 zeros and angles",async()=>{
  const {sceneFloat,sceneAngle}=await import("../../../crates/maktab-web/js/live-engine.mjs");
  const value=(bytes:Uint8Array)=>new DataView(bytes.buffer,bytes.byteOffset).getFloat32(0,true);
  assert.equal(value(sceneFloat(-0)),0);
  for(const [angle,want] of [[-90,270],[360,0],[-720,0],[725,5],[359.9999999,0],[-0,0]])
    assert.equal(value(sceneAngle(angle)),want);
});

test("Visio follows the pages relationship and accepts any relationship prefix",async()=>{
  const doc=await read(pack({
    "visio/_rels/document.xml.rels":rels(["pages","pages","drawing/list.xml"]),
    "visio/drawing/list.xml":'<Pages><Page ID="2"><Rel link:id="p"/></Page></Pages>',
    "visio/drawing/_rels/list.xml.rels":rels(["p","page","second.xml"]),
    "visio/drawing/second.xml":'<PageContents><Shapes><Shape ID="1"><Text>Foreground</Text></Shape></Shapes></PageContents>',
  }),"vsdx");
  assert.equal(doc.nodes[1].text,"Foreground");
});
