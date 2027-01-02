// What is in an open file, as the first version of a shared document: every paragraph, cell,
// formula, shape, connector and page. Only what is on the page is read. Speaker notes, comments,
// properties, macros and what was deleted under tracked changes stay in the file.
import { engine } from "./live-engine.mjs";

const MOST={entries:20000,bytes:400e6};
const decoder=new TextDecoder();
const need=(ok,code="unreadable")=>{ if(!ok) throw Error(code); };
const latin=bytes=>{ let out=""; for(let i=0;i<bytes.length;i+=8192) out+=String.fromCharCode(...bytes.subarray(i,i+8192)); return out; };

async function inflate(bytes,format,left) {
  const reader=new Blob([bytes]).stream().pipeThrough(new DecompressionStream(format)).getReader();
  const parts=[];
  let size=0;
  try {
    for(;;) {
      const {done,value}=await reader.read();
      if(done) break;
      size+=value.length;
      if(size>left){ await reader.cancel(); throw Error("too_large"); }
      parts.push(value);
    }
  } catch(error) { throw error.message==="too_large"?error:Error("unreadable"); }
  const out=new Uint8Array(size);
  let at=0;
  for(const part of parts){ out.set(part,at); at+=part.length; }
  return out;
}
/** The parts of an Office file. Each is unpacked when it is asked for, within one budget. */
export function unzip(bytes,maxInflatedBytes=MOST.bytes) {
  const view=new DataView(bytes.buffer,bytes.byteOffset,bytes.byteLength), files=new Map();
  let end=bytes.length-22;
  while(end>=0 && end>bytes.length-65600 && view.getUint32(end,true)!==0x06054b50) end--;
  need(end>=0 && view.getUint32(end,true)===0x06054b50);
  const count=view.getUint16(end+10,true);
  need(count<=MOST.entries,"too_large");
  let at=view.getUint32(end+16,true), declared=0;
  let left=Math.min(MOST.bytes,maxInflatedBytes);
  for(let i=0;i<count;i++) {
    need(at+46<=bytes.length && view.getUint32(at,true)===0x02014b50);
    // Reject oversized packages early. Also count actual bytes below, even if the index lies.
    declared+=view.getUint32(at+24,true);
    need(declared<=left,"too_large");
    const name=view.getUint16(at+28,true);
    const path=decoder.decode(bytes.subarray(at+46,at+46+name)).replace(/^\//,"");
    need(!files.has(path) && !path.split("/").includes(".."));
    files.set(path,{flags:view.getUint16(at+8,true),method:view.getUint16(at+10,true),
      size:view.getUint32(at+20,true),start:view.getUint32(at+42,true)});
    at+=46+name+view.getUint16(at+30,true)+view.getUint16(at+32,true);
  }
  return {relationships:new Map(),names:[...files.keys()],has:name=>files.has(name),async text(name) {
    const file=files.get(name);
    need(file && !(file.flags&1) && file.start+30<=bytes.length);
    need(view.getUint32(file.start,true)===0x04034b50);
    const from=file.start+30+view.getUint16(file.start+26,true)+view.getUint16(file.start+28,true);
    need(from+file.size<=bytes.length && (file.method===0 || file.method===8));
    const packed=bytes.subarray(from,from+file.size), out=file.method?await inflate(packed,"deflate-raw",left):packed;
    left-=out.length;
    need(left>=0,"too_large");
    return decoder.decode(out);
  }};
}

const ENTITY={lt:"<",gt:">",amp:"&",quot:'"',apos:"'"};
const plain=text=>text.includes("&")?text.replace(/&(#x?[0-9a-fA-F]+|\w+);/g,(all,name)=>{
  if(name[0]!=="#") return ENTITY[name]??all;
  const code=name[1]==="x"?parseInt(name.slice(2),16):Number(name.slice(1));
  return code>0 && code<=0x10ffff?String.fromCodePoint(code):"";
}):text;
class Node {
  constructor(name,attrs){ this.name=name; this.attrs=attrs; this.kids=[]; }
  one(...path){ let node=this; for(const name of path) node=node?.kids.find(kid=>kid.name===name); return node; }
  all(name){ return this.kids.filter(kid=>kid.name===name); }
  get words(){ return this.kids.map(kid=>typeof kid==="string"?kid:kid.words).join(""); }
}
// The prefixes that are read here. A file may bind any other prefix to the same namespace.
const ODF=new Map([["http://openoffice.org/2004/calc","oooc"],["urn:oasis:names:tc:opendocument:xmlns:of:1.2","of"],
  ...Object.entries({office:"office",text:"text",draw:"drawing",svg:"svg-compatible",table:"table",style:"style",fo:"xsl-fo-compatible"})
    .map(([prefix,name])=>["urn:oasis:names:tc:opendocument:xmlns:"+name+":1.0",prefix])]), USUAL=new Set(ODF.values());
/** The attributes of an OpenDocument element under the usual prefixes, and what its prefixes stand for. */
function usual(attrs,outer) {
  const declared=Object.entries(attrs).filter(([key])=>key.startsWith("xmlns:")).map(([key,uri])=>[key.slice(6),uri]);
  const scope=declared.length?new Map([...outer,...declared]):outer, out={};
  for(const [key,value] of Object.entries(attrs)) {
    const at=key.indexOf(":"), prefix=key.slice(0,Math.max(at,0)), uri=scope.get(prefix), known=ODF.get(uri);
    // A usual prefix can also stand for something else. Then it must not be taken for the usual one.
    const name=known?known+key.slice(at):uri!==undefined && USUAL.has(prefix)?"{"+uri+"}"+key.slice(at+1):key;
    need(!Object.hasOwn(out,name));
    // The language of a formula is named by a prefix too.
    out[name]=name==="table:formula"?value.replace(/^([^:=]+):(?==)/,(all,language)=>ODF.has(scope.get(language))?ODF.get(scope.get(language))+":":all):value;
  }
  return [out,scope];
}
/** A small XML reader. Names lose their prefix, and there are no document types to expand. */
export function xml(source,odf=false) {
  const root=new Node("",{}), open=[root], scopes=[new Map()];
  const tag=/<(?:!--[\s\S]*?--|\?[\s\S]*?\?|!\[CDATA\[([\s\S]*?)\]\]|!DOCTYPE[^>[]*(?:\[[\s\S]*?\])?\s*|(\/?)([^\s\/>]+)((?:\s+[^\s=>\/]+\s*=\s*(?:"[^"]*"|'[^']*'))*)\s*(\/?))>/g;
  let last=0;
  for(let found;(found=tag.exec(source));last=tag.lastIndex) {
    const [,data,close,full,attributes,empty]=found, top=open.at(-1);
    if(found.index>last) top.kids.push(plain(source.slice(last,found.index)));
    if(data!==undefined) top.kids.push(data);
    if(!full) continue;
    const name=full.slice(full.indexOf(":")+1);
    if(close){ need(open.length>1 && top.name===name); open.pop(); scopes.pop(); continue; }
    let attrs={}, scope;
    if(attributes) for(const [,key,,double,single] of attributes.matchAll(/([^\s=]+)\s*=\s*("([^"]*)"|'([^']*)')/g)) attrs[key]=plain(double??single);
    if(odf) [attrs,scope]=usual(attrs,scopes.at(-1));
    const node=new Node(name,attrs);
    top.kids.push(node);
    if(!empty){ need(open.length<500); open.push(node); scopes.push(scope); }
  }
  need(open.length===1);
  return root.kids.find(kid=>kid instanceof Node) ?? need(false);
}
const val=(node,...path)=>{ const at=path.length?node?.one(...path):node; return at?.attrs["w:val"]??at?.attrs.val; };
/** A switch such as <w:b/>. It can also say that it is off. */
const on=node=>!!node && !["0","false","off","none"].includes(val(node)??"");
async function relations(zip,part) {
  const at=part.lastIndexOf("/"), name=part.slice(0,at+1)+"_rels/"+part.slice(at+1)+".rels", out=new Map();
  if(!zip.has(name)) return out;
  if(zip.relationships.has(name)) return zip.relationships.get(name);
  const rels=xml(await zip.text(name));
  need(rels.name==="Relationships");
  for(const {attrs} of rels.all("Relationship")) {
    need(attrs.Id && attrs.Type && attrs.Target && !out.has(attrs.Id));
    if(attrs.TargetMode==="External") continue;
    // A target is meant from the folder of its part.
    const path=at<0 || attrs.Target.startsWith("/")?[]:part.slice(0,at).split("/");
    for(const step of attrs.Target.split("#")[0].split("/")) {
      if(step===".."){ need(path.length); path.pop(); }
      else if(step && step!==".") path.push(step);
    }
    out.set(attrs.Id,{path:path.join("/"),type:attrs.Type.split("/").pop()});
  }
  zip.relationships.set(name,out);
  return out;
}
/** The main part, wherever the file says it is. */
async function main(zip,usual) {
  const root=[...(await relations(zip,"")).values()].find(({type})=>type==="officeDocument")?.path;
  return root && zip.has(root)?root:usual;
}

// ---- Word ----
const JC={left:"start",start:"start",center:"center",right:"end",end:"end",both:"justify",distribute:"justify"};
function runs(node,out=[]) {
  for(const kid of node.kids) {
    if(typeof kid==="string" || kid.name==="del" || kid.name==="moveFrom") continue;
    if(kid.name!=="r") { if(["ins","moveTo","hyperlink","smartTag","sdt","sdtContent","fldSimple"].includes(kid.name)) runs(kid,out); continue; }
    const look=kid.one("rPr"), marks={};
    if(on(look?.one("b"))) marks.bold="true";
    if(on(look?.one("i"))) marks.italic="true";
    if(on(look?.one("u"))) marks.underline="true";
    const text=kid.kids.map(part=>part.name==="t"?part.words:part.name==="tab"?"\t":part.name==="br" || part.name==="cr"?"\n":
      part.name==="noBreakHyphen"?"\u2011":"").join("");
    if(!text) continue;
    const last=out.at(-1);
    if(last && JSON.stringify(last.marks)===JSON.stringify(marks)) last.text+=text; else out.push({text,marks});
  }
  return out;
}
const formatted=parts=>({text:parts.map(({text})=>text).join(""),...parts.some(({marks})=>Object.keys(marks).length) && {runs:parts}});
/** What a container holds: paragraphs and tables, also those inside content controls. */
const blocks=node=>node.kids.flatMap(kid=>typeof kid==="string"?[]:kid.name==="p" || kid.name==="tbl"?[kid]:
  ["sdt","sdtContent","ins","customXml"].includes(kid.name)?blocks(kid):[]);
async function docx(zip) {
  const body=xml(await zip.text(await main(zip,"word/document.xml"))).one("body");
  need(body);
  const nodes=[];
  let count=0;
  for(const block of blocks(body)) {
    const ref=String(count++);
    if(block.name==="p") {
      const look=block.one("pPr"), attrs={};
      if(on(look?.one("bidi"))) attrs.dir="rtl";
      const align=JC[val(look,"jc")], level=val(look,"numPr","ilvl");
      if(align && align!=="start") attrs.align=align;
      if(val(look,"pStyle")) attrs.style=val(look,"pStyle");
      if(look?.one("numPr") && val(look,"numPr","numId")!=="0") attrs.list=/^\d$/.test(level??"")?level:"0";
      nodes.push({ref,kind:"paragraph",attrs,...formatted(runs(block))});
      continue;
    }
    nodes.push({ref,kind:"table"});
    const text=cell=>{
      const out=[];
      for(const [i,part] of blocks(cell).entries()) {
        if(i) out.push({text:"\n",marks:{}});
        // One by one: a cell can hold more runs than a call can take arguments.
        if(part.name==="p") for(const run of runs(part)) out.push(run); else out.push({text:part.all("tr").map(tr=>tr.all("tc").map(tc=>text(tc).map(r=>r.text).join("")).join("\t")).join("\n"),marks:{}});
      }
      return out;
    };
    for(const [row,tr] of block.all("tr").entries()) {
      let col=0;
      for(const tc of tr.kids.flatMap(kid=>kid.name==="tc"?[kid]:kid.name==="sdt"?kid.one("sdtContent")?.all("tc")??[]:[])) {
        const rtl=on(blocks(tc)[0]?.one("pPr")?.one("bidi"));
        nodes.push({ref:ref+"."+row+"."+col,parent:ref,kind:"cell",attrs:{row:String(row),col:String(col),...rtl && {dir:"rtl"}},...formatted(text(tc))});
        col+=Math.max(1,Number(val(tc,"tcPr","gridSpan"))||1);
      }
    }
  }
  return {app:"nosos",nodes};
}

// ---- Excel ----
const column=letters=>[...letters.toUpperCase()].reduce((n,c)=>n*26+c.charCodeAt(0)-64,0)-1;
export const letters=n=>{ let out=""; for(n++;n>0;n=Math.floor((n-1)/26)) out=String.fromCharCode(65+(n-1)%26)+out; return out; };
/** A formula that several cells share, as it reads some rows and columns further on. */
export function shift(formula,rows,cols) {
  return formula.replace(/"(?:[^"]|"")*"|'(?:[^']|'')*'|(\$?)([A-Za-z]{1,3})(\$?)(\d{1,7})(?![\w(.])|[\w.]+/g,(all,fixCol,col,fixRow,row)=>{
    if(col===undefined) return all;
    const c=fixCol?column(col):column(col)+cols, r=fixRow?Number(row):Number(row)+rows;
    return c<0 || r<1?"#REF!":fixCol+letters(c)+fixRow+r;
  });
}
const DATES=new Set([14,15,16,17,18,19,20,21,22,45,46,47]);
const isDate=code=>/[ymdhs]/i.test(code.replace(/"[^"]*"|\[[^\]]*\]|\\./g,"")) && !/general/i.test(code);
/** A day number of Excel as a date that a person can read and type again. */
function date(value,since1904) {
  const days=Number(value)+(since1904?1462:0);
  if(!(days>=0 && days<2958466)) return value;
  const seconds=Math.round(days%1*86400), clock=[seconds/3600,seconds/60%60,...seconds%60?[seconds%60]:[]].map(n=>String(Math.floor(n)).padStart(2,"0")).join(":");
  if(days<1) return clock;
  // Excel counts a 29 February in 1900 that never was.
  const day=new Date(Date.UTC(1899,11,30)+(Math.floor(days)+(days<60?1:0))*864e5).toISOString().slice(0,10);
  return seconds?day+" "+clock:day;
}
/** A time of OpenDocument, such as PT01H02M03S, as hours, minutes and seconds. */
function duration(value="") {
  const found=/^(-?)P(?:(\d+)D)?(?:T(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)(?:[.,](\d+))?S)?)?$/.exec(value);
  if(!found || !found.slice(2).some(Boolean)) return value;
  const [days,hours,minutes,seconds]=found.slice(2,6).map(part=>Number(part??0)), total=((days*24+hours)*60+minutes)*60+seconds;
  if(!Number.isSafeInteger(total)) return value;
  const part=(found[6]??"").replace(/0+$/,""), rest=total%60;
  return found[1]+[total/3600,total/60%60,...rest || part?[rest]:[]].map(n=>String(Math.floor(n)).padStart(2,"0")).join(":")+(part && "."+part);
}
const flag=value=>/^(?:1|true)$/i.test(value??"");
const literal=value=>/^[=']/.test(value)?"'"+value:value;
/** The format that a column gives to its cells. Damaged columns leave open which one that is: Jadawel takes a column
 * zero, and an end before the first column, for the first column. */
function columnFormats(page) {
  const known=new Map();
  let columns;
  return col=>{
    if(known.has(col)) return known.get(col);
    columns??=page.all("cols").flatMap(cols=>cols.all("col")).map(({attrs})=>{
      need(/^\d+$/.test(attrs.min??"") && /^\d+$/.test(attrs.max??""),"unclear");
      const first=Number(attrs.min), last=Number(attrs.max);
      need(first>=1 && first<=last && last<=16384,"unclear");
      return {from:first-1,to:last,style:attrs.style};
    });
    need(columns.length<=16384,"unclear");
    const found=columns.filter(({from,to})=>from<=col && col<to);
    need(found.length<2,"unclear");
    known.set(col,found[0]?.style);
    return found[0]?.style;
  };
}
/** Which cell formats hide formulas. Jadawel always reads the style table under its usual name, whatever the case of its
 * letters, and other programs read the one that the workbook links to. If these are two, or a link leads nowhere,
 * nobody can tell which formulas are hidden. */
async function formulaFormats(zip,links,linked) {
  const usual="xl/styles.xml", same=name=>name.toLowerCase().split(/[\\/]/).filter(step=>step && step!==".").join("/");
  const named=[...links.values()].filter(({type})=>type==="styles").map(({path})=>{
    try { return [same(path),same(decodeURI(path))]; } catch { return [same(path)]; }
  });
  const found=zip.names.filter(name=>same(name)===usual || named.some(names=>names.includes(same(name))));
  need(found.length<2 && named.every(names=>found.some(name=>names.includes(same(name)))),"unclear");
  const styles=linked.path===found[0] && linked.styles || (found.length?xml(await zip.text(found[0])):undefined);
  // A cell format says itself that it hides formulas, or leaves it to the named style behind it.
  const hiding=xf=>flag(xf.one("protection")?.attrs.hidden), behind=(styles?.one("cellStyleXfs")?.all("xf")??[]).map(hiding);
  const hides=(styles?.one("cellXfs")?.all("xf")??[]).map(xf=>hiding(xf) ||
    (!xf.one("protection") || /^(?:0|false)$/i.test(xf.attrs.applyProtection??"")) && !!behind[Number(xf.attrs.xfId)]);
  // A format that the workbook does not have could mean anything.
  return id=>{ const n=/^\d+$/.test(id)?Number(id):-1; need(n===0 || n>0 && n<hides.length,"unclear"); return !!hides[n]; };
}
/** With `older`, a workbook as it was shared before hidden formulas were kept back. Only for telling such an
 * original from a damaged one. Nobody gets to see it. */
async function xlsx(zip,older=false) {
  const part=await main(zip,"xl/workbook.xml"), book=xml(await zip.text(part)), links=await relations(zip,part);
  const find=type=>[...links.values()].find(link=>link.type===type)?.path;
  const words=find("sharedStrings") && zip.has(find("sharedStrings"))?xml(await zip.text(find("sharedStrings"))).all("si"):[];
  // Without the reading aids over East Asian words.
  const say=node=>node.name==="rPh"?"":node.name==="t"?node.words:node.kids.map(kid=>typeof kid==="string"?"":say(kid)).join("");
  const styles=find("styles") && zip.has(find("styles"))?xml(await zip.text(find("styles"))):undefined;
  const codes=new Map((styles?.one("numFmts")?.kids??[]).filter(kid=>kid.attrs).map(({attrs})=>[Number(attrs.numFmtId),attrs.formatCode]));
  const dated=(styles?.one("cellXfs")?.all("xf")??[]).map(({attrs})=>{ const id=Number(attrs.numFmtId); return DATES.has(id) || codes.has(id) && isDate(codes.get(id)); });
  // Only a formula on a protected sheet asks for it.
  let secretive;
  const since1904=["1","true"].includes(book.one("workbookPr")?.attrs.date1904), nodes=[], hidden=new Map();
  for(const {attrs:sheet} of book.one("sheets").all("sheet")) {
    const link=links.get(sheet["r:id"]??Object.entries(sheet).find(([key])=>key.endsWith(":id"))?.[1]);
    if(link?.type!=="worksheet") continue;
    const page=xml(await zip.text(link.path)), attrs={name:sheet.name}, shared=new Map(), locked=!older && page.all("sheetProtection").some(({attrs})=>flag(attrs.sheet));
    const fromColumn=columnFormats(page), rows=new Set();
    if(["1","true"].includes(page.one("sheetViews","sheetView")?.attrs.rightToLeft)) attrs.dir="rtl";
    // `adrift` once a row has a number that Jadawel reads in another way: then it also counts on from another one.
    let row=-1, adrift=false;
    for(const line of page.one("sheetData")?.all("row")??[]) {
      row=line.attrs.r?Number(line.attrs.r)-1:row+1;
      adrift||=line.attrs.r!==undefined && !/^0*[1-9]\d{0,6}$/.test(line.attrs.r);
      const again=rows.has(row);
      rows.add(row);
      // A cell without a place comes behind the one before it. `lost` if nobody knows where that one is: Jadawel also
      // reads places such as $C$1.
      let col=-1, lost=false;
      for(const cell of line.all("c")) {
        const place=/^([A-Z]{1,3})(\d+)$/.exec(cell.attrs.r??"");
        if(cell.attrs.r!==undefined) lost=!place;
        col=place?column(place[1]):col+1;
        const {t}=cell.attrs, raw=cell.one("v")?.words??"", formula=cell.one("f");
        let value=t==="s"?words[Number(raw)]?say(words[Number(raw)]):"":t==="inlineStr"?cell.one("is")?say(cell.one("is")):"":t==="b"?(raw==="1"?"TRUE":"FALSE"):
          raw && !t && dated[Number(cell.attrs.s)]?date(raw,since1904):raw;
        let secret=false;
        if(formula && locked) {
          const own=cell.attrs.s;
          // Jadawel gives a cell without a format that of its row, also if that is format zero, or else that of
          // its column. To other programs it has format zero. Whichever of the two hides the formula is followed.
          if(own===undefined) need(row>=0 && !again && !adrift && !lost && (!place || Number(place[2])===row+1),"unclear");
          secretive??=await formulaFormats(zip,links,{path:find("styles"),styles});
          secret=own!==undefined?secretive(own):secretive(line.attrs.s??fromColumn(col)??0) || secretive(0);
        }
        let text=formula?.words;
        if(formula) {
          const {si}=formula.attrs;
          if(formula.attrs.t==="shared" && text) shared.set(si,{text,row,col});
          else if(formula.attrs.t==="shared" && shared.has(si)){ const from=shared.get(si); text=shift(from.text,row-from.row,col-from.col); }
        }
        if(secret) {
          // Share only the result that the file shows. Without one, nobody could tell what is missing.
          // An empty text is a result too, if the file says so.
          need(t==="inlineStr"?cell.one("is"):t==="str"?cell.one("v"):raw!=="" && (t!=="s" || words[Number(raw)]),"hidden");
          hidden.set(nodes.length+" c:"+row+":"+col,text);
        }
        if(text && !secret) value="="+text;
        else if(secret || !(older && formula) && (t==="s" || t==="inlineStr" || t==="str")) value=literal(value);
        if(value!=="") attrs["c:"+row+":"+col]=value;
      }
    }
    nodes.push({ref:sheet.sheetId,kind:"sheet",attrs});
  }
  // Only for checking an export on this device. Neither JSON nor a copy of the document has it.
  return Object.defineProperty({app:"jadawel",nodes},"hidden",{value:hidden});
}
function csv(text,delimiter) {
  const first=text.slice(0,text.indexOf("\n")+1 || undefined), attrs={name:"Sheet1"};
  const comma=delimiter??[",",";","\t"].sort((a,b)=>first.split(b).length-first.split(a).length)[0];
  let row=0, col=0, at=0;
  while(at<text.length) {
    let value="";
    if(text[at]==='"') {
      for(at++;at<text.length;at++) if(text[at]!=='"') value+=text[at]; else if(text[at+1]==='"'){ value+='"'; at++; } else { at++; break; }
    }
    while(at<text.length && text[at]!==comma && text[at]!=="\n" && text[at]!=="\r") value+=text[at++];
    if(value) attrs["c:"+row+":"+col]=value;
    if(text[at]===comma){ col++; at++; continue; }
    if(text[at]==="\r") at++;
    if(text[at]==="\n") at++;
    row++; col=0;
  }
  return {app:"jadawel",nodes:[{ref:"1",kind:"sheet",attrs}]};
}

// ---- PowerPoint ----
const points=n=>String(Math.round(Number(n)/12700*100)/100);
const pair=(a,b)=>a+","+b;
const solid=node=>{ const color=node?.one("solidFill","srgbClr")?.attrs.val; return /^[0-9A-Fa-f]{6}$/.test(color??"")?"#"+color.toLowerCase():undefined; };
/** Move and scale what is in a group to where it is on the slide. */
function through(group,box) {
  if(!group || !box) return box;
  const [sx,sy]=[group.w/(group.cw||group.w||1),group.h/(group.ch||group.h||1)];
  return {...box,x:group.x+(box.x-group.cx)*sx,y:group.y+(box.y-group.cy)*sy,w:box.w*sx,h:box.h*sy};
}
function box(frame) {
  const off=frame?.one("off")?.attrs, ext=frame?.one("ext")?.attrs;
  if(!off || !ext) return;
  const out={x:Number(off.x),y:Number(off.y),w:Number(ext.cx),h:Number(ext.cy),angle:Number(frame.attrs.rot??0)/60000};
  const from=frame.one("chOff")?.attrs, size=frame.one("chExt")?.attrs;
  return {...out,cx:Number(from?.x??out.x),cy:Number(from?.y??out.y),cw:Number(size?.cx??out.w),ch:Number(size?.cy??out.h)};
}
const holder=shape=>shape?.kids.find(kid=>kid.name?.startsWith("nv"))?.one("nvPr","ph")?.attrs;
async function pptx(zip) {
  const part=await main(zip,"ppt/presentation.xml"), show=xml(await zip.text(part)), links=await relations(zip,part), nodes=[], pages=new Map();
  const size=show.one("sldSz")?.attrs;
  const page=path=>{
    if(!pages.has(path)) pages.set(path,(async()=>({tree:xml(await zip.text(path)).one("cSld","spTree"),links:await relations(zip,path)}))());
    return pages.get(path);
  };
  let count=0;
  for(const {attrs} of show.one("sldIdLst")?.all("sldId")??[]) {
    const path=links.get(attrs["r:id"]??Object.entries(attrs).find(([key])=>key.endsWith(":id"))?.[1])?.path;
    need(path && zip.has(path));
    const slide=xml(await zip.text(path)), own=await relations(zip,path), ref=attrs.id;
    nodes.push({ref,kind:"slide",attrs:{name:String(++count),...size && {size:pair(points(size.cx),points(size.cy))},...["0","false"].includes(slide.attrs.show) && {hidden:"true"}}});
    // A title without a place has that of its layout, or of the master behind it.
    const behind=[];
    for(let from=own,type="slideLayout";behind.length<2;type="slideMaster") {
      const next=[...from.values()].find(link=>link.type===type)?.path;
      if(!next || !zip.has(next)) break;
      const found=await page(next);
      behind.push(found.tree);
      from=found.links;
    }
    const kin={ctrTitle:"title",subTitle:"body",obj:"body"};
    const inherited=ph=>{
      for(const tree of behind) {
        const all=tree?.kids.filter(holder)??[], type=ph.type??"obj", same=t=>(kin[t]??t);
        const found=all.find(s=>ph.idx!==undefined && holder(s).idx===ph.idx) ?? all.find(s=>same(holder(s).type??"obj")===same(type));
        const place=box(found?.one("spPr","xfrm"));
        if(place) return place;
      }
    };
    const walk=(tree,groups)=>{
      for(const shape of tree.kids) {
        if(typeof shape==="string") continue;
        if(shape.name==="grpSp"){ walk(shape,[box(shape.one("grpSpPr","xfrm")),...groups]); continue; }
        // Newer drawings come with a picture for older programs. One of the two is enough.
        if(shape.name==="AlternateContent"){ const choice=shape.one("Fallback")??shape.one("Choice"); if(choice) walk(choice,groups); continue; }
        if(!["sp","pic","graphicFrame","cxnSp"].includes(shape.name)) continue;
        const look=shape.one("spPr"), frame=look?.one("xfrm")??shape.one("xfrm"), ph=holder(shape), info=shape.kids.find(kid=>kid.name?.startsWith("nv"))?.one("cNvPr")?.attrs;
        const place=groups.reduce((at,group)=>through(group,at),box(frame)??(ph && inherited(ph)));
        const out={name:info?.name??"",shape:shape.name==="pic"?"picture":shape.name==="cxnSp"?"line":shape.name==="graphicFrame"?"table":look?.one("prstGeom")?.attrs.prst??"rect"};
        if(place) {
          Object.assign(out,{at:pair(points(place.x),points(place.y)),size:pair(points(place.w),points(place.h))});
          if(place.angle) out.angle=String(Math.round(place.angle*100)/100);
          if(shape.name==="cxnSp" && ["1","true"].includes(frame?.attrs.flipV)!==["1","true"].includes(frame?.attrs.flipH)) out.line="up";
        }
        const fill=solid(look), stroke=solid(look?.one("ln"));
        if(fill) out.fill=fill;
        if(stroke) out.stroke=stroke;
        const line=p=>p.kids.map(kid=>kid.name==="r" || kid.name==="fld"?kid.one("t")?.words??"":kid.name==="br"?"\n":kid.name==="tab"?"\t":"").join("");
        const table=shape.one("graphic","graphicData","tbl"), paragraphs=shape.one("txBody")?.all("p")??[];
        if(["1","true"].includes(paragraphs[0]?.one("pPr")?.attrs.rtl)) out.dir="rtl";
        const text=table?table.all("tr").map(tr=>tr.all("tc").map(tc=>(tc.one("txBody")?.all("p")??[]).map(line).join(" ")).join("\t")).join("\n"):paragraphs.map(line).join("\n");
        nodes.push({ref:ref+"."+(info?.id??"")+"."+nodes.length,parent:ref,kind:"shape",attrs:out,text});
      }
    };
    walk(slide.one("cSld","spTree"),[]);
  }
  return {app:"shara2e7",nodes};
}

// ---- Diagrams ----
const style=text=>Object.fromEntries((text??"").split(";").filter(Boolean).map(item=>{ const at=item.indexOf("="); return at<0?["",item]:[item.slice(0,at),item.slice(at+1)]; }));
/** The words of a label that was written as HTML. */
function htmlWords(value) {
  let out="";
  for(let i=0;i<value.length;) {
    const at=value.indexOf("<",i);
    if(at<0){ out+=value.slice(i); break; }
    out+=value.slice(i,at);
    const end=value.indexOf(">",at+1);
    const tag=value.slice(at+1,end<0?value.length:end).trim();
    if(/^(?:br|\/div|\/p|\/li)(?:\s|\/|$)/i.test(tag)) out+="\n";
    if(end<0) break;
    i=end+1;
  }
  return plain(out.replaceAll("&nbsp;"," ")).trim();
}
const label=(value,html)=>html?htmlWords(value):value;
async function drawio(text) {
  const root=xml(text), nodes=[], number=n=>String(Math.round(Number(n??0)*100)/100||0), hex=c=>/^#[0-9a-f]{6}$/i.test(c??"")?c.toLowerCase():undefined;
  const pages=root.name==="mxfile"?root.all("diagram"):[root];
  for(const [i,page] of pages.entries()) {
    let model=page.name==="mxGraphModel"?page:page.one("mxGraphModel");
    if(!model) {
      const packed=Uint8Array.from(atob(page.words.trim()),c=>c.charCodeAt(0));
      model=xml(decodeURIComponent(latin(await inflate(packed,"deflate-raw",MOST.bytes))));
    }
    const ref="page-"+i, cells=new Map();
    const {pageWidth,pageHeight}=model.attrs;
    nodes.push({ref,kind:"page",attrs:{name:page.attrs.name??String(i+1),...pageWidth && pageHeight && {size:pair(number(pageWidth),number(pageHeight))}}});
    for(const item of model.one("root")?.kids??[]) {
      if(typeof item==="string") continue;
      // An object with data of its own stands around its cell and has the id and the label.
      const cell=item.name==="mxCell"?item:item.one("mxCell");
      if(cell) cells.set(item.attrs.id??cell.attrs.id,{...cell.attrs,value:item.attrs.label??cell.attrs.value??"",area:cell.one("mxGeometry")});
    }
    const place=id=>{
      const cell=cells.get(id), at=cell?.area?.attrs;
      if(!cell || cell.vertex!=="1" || !at) return {x:0,y:0};
      const parent=place(cell.parent), outer=cells.get(cell.parent)?.area?.attrs;
      return at.relative==="1"?{x:parent.x+Number(at.x??0)*Number(outer?.width??0),y:parent.y+Number(at.y??0)*Number(outer?.height??0)}:{x:parent.x+Number(at.x??0),y:parent.y+Number(at.y??0)};
    };
    const name=id=>ref+"."+id;
    // A label that is a cell of its own on a line goes with the line.
    for(const [id,cell] of cells) if(cell.vertex==="1" && cell.area && cells.get(cell.parent)?.edge!=="1") {
      const look=style(cell.style), {x,y}=place(id), at=cell.area.attrs;
      const shape=look.shape??(look[""] && !/^(text|html)$/.test(look[""])?look[""]:look.rounded==="1"?"rounded":look[""]==="text"?"text":"rect");
      nodes.push({ref:name(id),parent:ref,kind:"node",text:label(cell.value,look.html==="1"),attrs:{shape,at:pair(number(x),number(y)),size:pair(number(at.width),number(at.height)),
        ...look.textDirection==="rtl" && {dir:"rtl"},...Number(look.rotation) && {angle:number(look.rotation)},
        ...hex(look.fillColor) && {fill:hex(look.fillColor)},...hex(look.strokeColor) && {stroke:hex(look.strokeColor)}}});
    }
    for(const [id,cell] of cells) if(cell.edge==="1") {
      const look=style(cell.style), base=place(cell.parent);
      const free=as=>{ const at=cell.area?.all("mxPoint").find(p=>p.attrs.as===as)?.attrs; return at && pair(number(base.x+Number(at.x??0)),number(base.y+Number(at.y??0))); };
      const end=(cellId,as)=>cells.get(cellId)?.vertex==="1" && cells.get(cellId).area?name(cellId):free(as);
      const from=end(cell.source,"sourcePoint"), to=end(cell.target,"targetPoint");
      const texts=[cell.value,...[...cells.values()].filter(c=>c.parent===id && c.vertex==="1").map(c=>c.value)].filter(Boolean);
      nodes.push({ref:name(id),parent:ref,kind:"connector",text:texts.map(t=>label(t,look.html==="1")).join("\n"),attrs:{...from && {from},...to && {to},
        route:/orthogonal|elbow|entityRelation/.test(look.edgeStyle??"")?"orthogonal":"straight",...hex(look.strokeColor) && {stroke:hex(look.strokeColor)}}});
    }
  }
  return {app:"rosoom",nodes};
}

// ---- PDF ----
/** The pages and their sizes. The file itself stays as it is, and its digest names the version
    that notes belong to. */
async function pdf(bytes,maxInflatedBytes=MOST.bytes) {
  const file=latin(bytes);
  let objects=file, left=Math.min(MOST.bytes,maxInflatedBytes);
  for(const found of file.matchAll(/\/Type\s*\/ObjStm\b[^]*?stream\r?\n/g)) {
    const start=found.index+found[0].length, end=file.indexOf("endstream",start);
    if(end<0 || !/\/FlateDecode/.test(found[0])) continue;
    try {
      const text=await inflate(bytes.subarray(start,end),"deflate",left);
      left-=text.length;
      objects+="\n"+latin(text);
    } catch(error) {
      if(error.message==="too_large") throw error;
      // A damaged part has no pages for us.
    }
  }
  // Incremental updates can repeat the same page object. Count its last definition
  // once, in the original order, while retaining pages in object streams.
  const pages=new Map();
  objects=objects.replace(/\b(\d+)\s+(\d+)\s+obj\s*(<<(?:(?!endobj)[\s\S])*?>>)\s*endobj/g,(whole,id,generation,dict)=>{
    if(!/\/Type\s*\/Page\b/.test(dict)) return whole;
    pages.set(id+" "+generation,dict);
    return "";
  });
  objects+="\n"+[...pages.values()].join("\n");
  const boxes=[...objects.matchAll(/<<(?:[^<>]|<<(?:[^<>]|<<[^<>]*>>|<[^<>]*>)*>>|<[^<>]*>)*>>/g)].map(([text])=>text).filter(text=>/\/Type\s*\/Page(?![\w])/.test(text));
  const area=text=>/\/MediaBox\s*\[\s*([-\d.]+)\s+([-\d.]+)\s+([-\d.]+)\s+([-\d.]+)\s*\]/.exec(text)?.slice(1).map(Number);
  const usual=area(objects)??[0,0,595,842];
  const revision=Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256",bytes)),b=>b.toString(16).padStart(2,"0")).join("");
  need(boxes.length>0);
  return {app:"wathaeq",revision,nodes:boxes.map((text,i)=>{
    const [x,y,w,h]=area(text)??usual;
    return {ref:String(i+1),kind:"page",attrs:{name:String(i+1),size:pair(String(Math.round(Math.abs(w-x)*100)/100),String(Math.round(Math.abs(h-y)*100)/100))}};
  })};
}

/** An empty document, as each application starts one. */
export const blank=app=>({app,nodes:[{nosos:{ref:"0",kind:"paragraph"},jadawel:{ref:"1",kind:"sheet",attrs:{name:"Sheet1"}},
  shara2e7:{ref:"1",kind:"slide",attrs:{name:"1",size:"960,540"}},rosoom:{ref:"page-0",kind:"page",attrs:{name:"1",size:"1100,850"}}}[app]??need(false,"unsupported")]});
/** A shared document as a file that can be shared again. Its nodes are named by their ids. */
export const write=(view,threads)=>JSON.stringify({maktab:1,app:view.app,revision:view.revision,nodes:view.list().map(({id,parent,kind,attrs:{ref,...attrs},text,runs})=>
  ({ref:id,...parent && {parent},kind,attrs,...text && {text},...runs && {runs:runs.map(({text,marks={}})=>({text,marks}))}})),threads});
/** Read a file, known by its ending: {app, nodes, revision?}. */
export async function read(bytes,ending,zip,maxInflatedBytes) {
  const text=()=>decoder.decode(bytes);
  if(ending==="docx") return docx(zip??unzip(bytes));
  if(ending==="xlsx") return xlsx(zip??unzip(bytes));
  if(ending==="pptx") return pptx(zip??unzip(bytes));
  if(ending==="vsdx") return visio(zip??unzip(bytes));
  if(ending==="pdf") return pdf(bytes,maxInflatedBytes);
  if(["odt","ods","odp","odg"].includes(ending)) return openDocument(bytes,ending);
  if(ending==="md") return markdown(text());
  if(ending==="tsv") return csv(text(),"\t");
  if(ending==="svg"&&bytes.length) {
    const svg=xml(text());
    need(svg.name==="svg");
    return drawing(svg,false,true);
  }
  if(ending==="csv") return csv(text());
  if(["drawio","mktb"].includes(ending) && /^\s*(<\?xml[^>]*>\s*)?<mx/.test(text().slice(0,300).replace(/^\ufeff/,""))) return drawio(text());
  if(ending==="txt") return {app:"nosos",nodes:text().split(/\r?\n/).map((line,i)=>({ref:String(i),kind:"paragraph",text:line}))};
  if(ending==="json") {
    const {maktab,app,nodes,revision,threads=[]}=JSON.parse(text());
    need(maktab===1 && Array.isArray(nodes),"unsupported");
    need(Array.isArray(threads));
    return {app,nodes,revision,threads};
  }
  throw Error("unsupported");
}

// Shared readers only import visible elements. In particular, do not walk change
// histories, annotations, SVG scripts, external resources or presentation notes.
const rtl=text=>/^[^\p{L}]*[\u0590-\u08ff]/u.test(text)?{dir:"rtl"}:{};
function markdown(source) {
  const nodes=source.split(/\r?\n/).map((line,i)=>{
    const match=/^(?:(#{1,6})|(\s*)(?:[-*+]|\d+[.)]))\s+/.exec(line);
    const body=line.slice(match?.[0].length??0), attrs=rtl(body), parts=[];
    if(match?.[1]) attrs.style="Heading"+match[1].length;
    else if(match) attrs.list=String(Math.min(9,Math.floor(match[2].length/2)));
    let at=0;
    for(const m of body.matchAll(/(\*\*|__|\*|_)([^*_]+?)\1/g)) {
      if(at<m.index) parts.push({text:body.slice(at,m.index),marks:{}});
      parts.push({text:m[2],marks:{[m[1].length===2?"bold":"italic"]:"true"}});
      at=m.index+m[0].length;
    }
    if(at<body.length) parts.push({text:body.slice(at),marks:{}});
    return {ref:String(i),kind:"paragraph",attrs,...formatted(parts)};
  });
  return {app:"nosos",nodes};
}
function visible(node,marks={},out=[]) {
  for(const kid of node.kids) {
    if(typeof kid==="string") { if(kid) out.push({text:kid,marks}); continue; }
    if(["span","a","tspan"].includes(kid.name)) {
      const style=kid.attrs["text:style-name"]??"";
      visible(kid,{...marks,.../bold|strong/i.test(style)&&{bold:"true"},.../italic|emphasis/i.test(style)&&{italic:"true"}},out);
    } else if(["tab","line-break","s"].includes(kid.name)) {
      const n=Number(kid.attrs["text:c"]??1);
      need(Number.isInteger(n)&&n>0&&n<=4096,"too_large");
      out.push({text:kid.name==="tab"?"\t":kid.name==="s"?" ".repeat(n):"\n",marks});
    }
  }
  return out;
}
function odt(body) {
  const nodes=[];
  function walk(node,level=-1) {
    for(const kid of node.kids) {
      if(["section","list","list-item"].includes(kid.name)) walk(kid,level+Number(kid.name==="list"));
      if(!["h","p"].includes(kid.name)) continue;
      const parts=formatted(visible(kid)), attrs=rtl(parts.text);
      if(level>=0) attrs.list=String(Math.min(level,9));
      if(kid.name==="h") attrs.style="Heading"+(kid.attrs["text:outline-level"]??1);
      nodes.push({ref:String(nodes.length),kind:"paragraph",attrs,...parts});
    }
  }
  walk(body);
  return {app:"nosos",nodes};
}
/** Whether a cell style hides formulas. The styles it is based on can say so for it. */
async function formulaLocks(zip,content) {
  const common=zip.has("styles.xml")?xml(await zip.text("styles.xml"),true).one("styles"):undefined;
  const cells=(from,kind="style")=>(from?.all(kind)??[]).filter(({attrs})=>attrs["style:family"]==="table-cell");
  const byName=from=>new Map(cells(from).map(style=>[style.attrs["style:name"],style]));
  const own=byName(content.one("automatic-styles")), named=byName(common);
  const lock=style=>style?.all("table-cell-properties").map(({attrs})=>attrs["style:cell-protect"]).find(Boolean);
  const known=new Map();
  return name=>{
    if(known.has(name)) return known.get(name);
    const seen=new Set();
    let at=own.get(name)??named.get(name)??named.get("Default"), found;
    for(;at && !seen.has(at) && !(found=lock(at));at=named.get(at.attrs["style:parent-style-name"])) seen.add(at);
    const hides=/(?:^|\s)(?:formula-hidden|hidden-and-protected)(?:\s|$)/.test(found??lock(cells(common,"default-style")[0])??"");
    known.set(name,hides);
    return hides;
  };
}
/** The style that each column of a table gives to its cells. */
function columnStyles(table) {
  const out=[];
  let end=0;
  (function walk(node) {
    for(const kid of node.kids) {
      if(["table-columns","table-header-columns","table-column-group"].includes(kid.name)) walk(kid);
      if(kid.name!=="table-column") continue;
      const n=Number(kid.attrs["table:number-columns-repeated"]??1);
      need(Number.isSafeInteger(n) && n>0);
      end+=n;
      out.push({end,name:kid.attrs["table:default-cell-style-name"]});
    }
  })(table);
  return col=>out.find(({end})=>col<end)?.name;
}
/** All rows of a table in their order, also those in groups and at the top of each printed page. */
const tableRows=node=>node.kids.flatMap(kid=>kid.name==="table-row"?[kid]:
  ["table-rows","table-header-rows","table-row-group"].includes(kid.name)?tableRows(kid):[]);
async function ods(body,zip,content) {
  let remaining=100000, bytes=25000000;
  const repeat=(node,axis,max)=>{
    const n=Number(node.attrs["table:number-"+axis+"-repeated"]??1);
    need(Number.isSafeInteger(n)&&n>0&&n<=max,"too_large");
    return n;
  };
  const isLocked=table=>flag(table.attrs["table:protected"]);
  const hides=body.all("table").some(isLocked) && await formulaLocks(zip,content);
  const nodes=body.all("table").map((table,index)=>{
    const attrs={name:table.attrs["table:name"]??"Sheet"+(index+1)}, usualStyle=isLocked(table) && columnStyles(table);
    let row=0;
    for(const line of tableRows(table)) {
      const rows=repeat(line,"rows",1048576-row);
      let col=0;
      for(const cell of line.kids) {
        if(!["table-cell","covered-table-cell"].includes(cell.name)) continue;
        const cols=repeat(cell,"columns",16384-col), a=cell.attrs, formula=a["table:formula"];
        const text=()=>cell.all("p").map(p=>formatted(visible(p)).text).join("\n");
        const typed=a["office:value"]??a["office:date-value"]??a["office:boolean-value"]??a["office:string-value"];
        let result=typed??(text() || duration(a["office:time-value"]));
        // A repeated cell can reach over columns with different styles, so each column is asked.
        const style=a["table:style-name"]??line.attrs["table:default-cell-style-name"];
        const secret=formula && usualStyle?Array.from({length:cols},(_,x)=>hides(style??usualStyle(col+x))):[];
        if(secret.includes(true)) {
          // An error is an empty string with its name only in the text of the cell.
          result||=text() || duration(a["office:time-value"]);
          // An empty text is a result too, if the file says so.
          need(result || a["office:value-type"]==="string" && (typed!==undefined || cell.one("p")),"hidden");
        }
        result=literal(result);
        const open=formula?.replace(/^(of|oooc):=/,"=").replace(/\[\.([A-Z$0-9]+)(?::\.([A-Z$0-9]+))?\]/gi,(_,x,y)=>y?x+":"+y:x);
        const says=x=>open && !secret[x]?open:result;
        // Count only what is written, and before it is written.
        const filled=Array.from({length:says(0) || secret.length?cols:0},(_,x)=>x).filter(says);
        remaining-=rows*filled.length;
        for(const x of filled) bytes-=says(x).length*rows;
        need(remaining>=0&&bytes>=0,"too_large");
        for(let y=0;y<rows && filled.length;y++) for(const x of filled) {
          const value=open && !secret[x]?shift(open,y,x):result;
          // References can grow on the way.
          bytes-=value.length-says(x).length;
          need(bytes>=0,"too_large");
          attrs["c:"+(row+y)+":"+(col+x)]=value;
        }
        col+=cols;
      }
      row+=rows;
    }
    return {ref:String(index+1),kind:"sheet",attrs};
  });
  return {app:"jadawel",nodes};
}
function lengthPt(input,fallback=0) {
  const m=/^(-?[\d.]+)(pt|px|cm|mm|in)?$/.exec(input);
  if(!m) return fallback;
  return Math.round(Number(m[1])*({pt:1,px:.75,cm:72/2.54,mm:72/25.4,in:72}[m[2]]??1)*100)/100;
}
function drawing(body,slides,svg=false) {
  const nodes=[];
  for(const [i,page] of (svg?[body]:body.all("page")).entries()) {
    const parent="p"+i;
    nodes.push({kind:slides?"slide":"page",ref:parent,attrs:{name:page.attrs["draw:name"]??String(i+1),size:slides?"960,540":pair(lengthPt(page.attrs.width,1100),lengthPt(page.attrs.height,850))}});
    const reference=id=>parent+"."+id;
    function walk(group) {
      for(const shape of group.kids) {
        if(svg && shape.name==="g" && shape.attrs["data-maktab"]==="labelled-box"
           && shape.kids.length===2 && shape.kids[0].name==="rect" && shape.kids[1].name==="text") {
          const box=shape.kids[0];
          box.attrs["aria-label"]=formatted(visible(shape.kids[1])).text;
          walk({kids:[box]});
          continue;
        }
        if(["g","group"].includes(shape.name)){ walk(shape); continue; }
        if(!["frame","custom-shape","rect","ellipse","circle","text","line","connector","path","polygon","polyline"].includes(shape.name)) continue;
        const a=shape.attrs, dim=(key,fallback)=>lengthPt(a["svg:"+key]??a[key],fallback);
        const ref=reference(a["draw:id"]??a["xml:id"]??a.id??"item-"+nodes.length);
        const line=["connector","line"].includes(shape.name);
        const text=shape.name==="text"?formatted(visible(shape)).text:(shape.one("text-box")??shape).all("p").map(p=>formatted(visible(p)).text).join("\n")||a["aria-label"]||"";
        const attrs={...rtl(text)};
        if(line&&!slides) {
          attrs.from=a["draw:start-shape"]?reference(a["draw:start-shape"]):pair(dim("x1"),dim("y1"));
          attrs.to=a["draw:end-shape"]?reference(a["draw:end-shape"]):pair(dim("x2"),dim("y2"));
        } else {
          attrs.at=pair(dim("x",dim("cx")-dim("r")),dim("y",dim("cy")-dim("r")));
          attrs.size=pair(dim("width",dim("r")*2||100),dim("height",dim("r")*2||40));
          attrs.shape=line?"line":shape.name;
          if(/^#[0-9a-f]{6}$/i.test(a.fill)) attrs.fill=a.fill.toLowerCase();
        }
        nodes.push({ref,parent,kind:slides?"shape":line?"connector":"node",attrs,text});
      }
    }
    walk(page);
  }
  return {app:slides?"shara2e7":"rosoom",nodes};
}
async function openDocument(bytes,ending) {
  const zip=unzip(bytes), family={odt:"text",ods:"spreadsheet",odp:"presentation",odg:"graphics"}[ending];
  if(zip.has("mimetype")) need(await zip.text("mimetype")==="application/vnd.oasis.opendocument."+family);
  const content=xml(await zip.text("content.xml"),true), body=content.one("body",ending==="odg"?"drawing":family);
  need(body);
  return ending==="odt"?odt(body):ending==="ods"?ods(body,zip,content):drawing(body,ending==="odp");
}

const encodeFile=s=>new TextEncoder().encode(s);
const escapeXml=s=>String(s??"").replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f]/g,"").replaceAll("&","&amp;").replaceAll("<","&lt;").replaceAll(">","&gt;").replaceAll('"',"&quot;");
// ZIP method 0, no extra fields. ODF clients can identify the document at offset 38.
function packageOdf(family,body) {
  const mime="application/vnd.oasis.opendocument."+family;
  const urn="urn:oasis:names:tc:opendocument:xmlns:";
  const ns=Object.entries({office:"office",text:"text",draw:"drawing",svg:"svg-compatible",table:"table",style:"style",fo:"xsl-fo-compatible"})
    .map(([prefix,name])=>'xmlns:'+prefix+'="'+urn+name+':1.0"').join(" ");
  const styles=["Bold","Italic","BoldItalic"].map(name=>'<style:style style:family="text" style:name="'+name+'"><style:text-properties '+
    (name.includes("Bold")?'fo:font-weight="bold" ':"")+(name.includes("Italic")?'fo:font-style="italic"':"")+'/></style:style>').join("");
  const files={mimetype:mime,"content.xml":'<office:document-content '+ns+' xmlns:of="urn:oasis:names:tc:opendocument:xmlns:of:1.2" office:version="1.3"><office:automatic-styles>'+styles+
    '</office:automatic-styles><office:body><office:'+family+'>'+body+'</office:'+family+'></office:body></office:document-content>',
    "META-INF/manifest.xml":'<manifest:manifest xmlns:manifest="'+urn+'manifest:1.0" manifest:version="1.3"><manifest:file-entry manifest:full-path="/" manifest:media-type="'+mime+
      '"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>'};
  return archive(files);
}
function archive(files) {
  const parts=[],directory=[];
  let offset=0;
  for(const [path,contents] of Object.entries(files)) {
    const data=encodeFile(contents), name=encodeFile(path);
    let crc=-1;
    for(const byte of data) {
      crc^=byte;
      for(let j=0;j<8;j++) crc=(crc>>>1)^((crc&1)?0xedb88320:0);
    }
    const header=new Uint8Array(30), entry=new Uint8Array(46), h=new DataView(header.buffer), d=new DataView(entry.buffer);
    h.setUint32(0,0x04034b50,true); h.setUint16(4,20,true); h.setUint16(12,33,true);
    h.setUint32(14,~crc,true); h.setUint32(18,data.length,true); h.setUint32(22,data.length,true); h.setUint16(26,name.length,true);
    d.setUint32(0,0x02014b50,true); d.setUint16(4,20,true); entry.set(header.subarray(4),6); d.setUint32(42,offset,true);
    parts.push(header,name,data); directory.push(entry,name);
    offset+=30+name.length+data.length;
  }
  const size=directory.reduce((n,item)=>n+item.length,0), out=new Uint8Array(offset+size+22), end=new DataView(out.buffer,offset+size);
  end.setUint32(0,0x06054b50,true); end.setUint16(8,3,true); end.setUint16(10,3,true); end.setUint32(12,size,true); end.setUint32(16,offset,true);
  let at=0;
  for(const item of [...parts,...directory]) {out.set(item,at);at+=item.length;}
  return out;
}
function wordsFile(nodes,ext) {
  const lines=nodes.filter(n=>n.kind!=="table").map(({text,runs,attrs})=>{
    const level=/^Heading([1-6])$/.exec(attrs.style)?.[1];
    const line=(runs?.length?runs:[{text:text??""}]).map(({text,marks={}})=>{
      const mark=(marks.bold?"**":"")+(marks.italic?"*":"");
      const name=(marks.bold?"Bold":"")+(marks.italic?"Italic":"");
      if(ext==="txt") return text;
      if(ext==="md") return mark+text+mark;
      const safe=escapeXml(text).replaceAll("\n","<text:line-break/>").replaceAll("\t","<text:tab/>");
      return name?'<text:span text:style-name="'+name+'">'+safe+'</text:span>':safe;
    }).join("");
    if(ext==="txt") return line;
    if(ext==="md") return (level?"#".repeat(+level)+" ":attrs.list?"  ".repeat(+attrs.list)+"- ":"")+line;
    const p=level?'<text:h text:outline-level="'+level+'">'+line+'</text:h>':"<text:p>"+line+"</text:p>";
    return attrs.list?"<text:list><text:list-item>"+p+"</text:list-item></text:list>":p;
  });
  return ext==="md"||ext==="txt"?encodeFile(lines.join("\n")):packageOdf("text",lines.join(""));
}
function gridFile(nodes,ext) {
  const odf=ext==="ods", sep=ext==="tsv"?"\t":",";
  need(odf||nodes.length===1,"unsupported");
  let budget=1000000;
  const sheets=nodes.map(({attrs})=>{
    const rows=[];
    for(const [key,value] of Object.entries(attrs)) if(key.startsWith("c:")) {
      const [,r,c]=key.split(":").map(Number);
      need(r<1048576&&c<16384,"too_large");
      (rows[r]??=[])[c]=value;
    }
    budget-=rows.length+rows.reduce((n,row)=>n+row.length,0);
    need(budget>=0,"too_large");
    const lines=Array.from(rows,row=>{
      const values=Array.from(row??[],(value="")=>{
        if(!odf) {
          // Formulae supported by the live grid are arithmetic or local range calculations.
          const arithmetic=/^=(?:(?:SUM|AVERAGE|MIN|MAX|COUNT|ROUND)\(|\$?[A-Z]{1,3}\$?\d+|[\d.,: $()+*/^-])+$/i;
          if(/^\s*[=+@-]/.test(value)&&!arithmetic.test(value)&&!/^[-+]\d+(?:\.\d+)?$/.test(value)) value="'"+value;
          return '"'+value.replaceAll('"','""')+'"';
        }
        if(!value) return "<table:table-cell/>";
        if(value.startsWith("=")) {
          const formula=value.replace(/\b([A-Z]+\d+)(?::([A-Z]+\d+))?\b/g,(_,a,b)=>b?"[."+a+":."+b+"]":"[."+a+"]");
          return '<table:table-cell table:formula="of:'+escapeXml(formula)+'" office:value-type="float"/>';
        }
        const type=/^-?\d+(\.\d+)?$/.test(value)?'float" office:value="'+value:'string';
        return '<table:table-cell office:value-type="'+type+'"><text:p>'+escapeXml(value.replace(/^'(?=[='])/,""))+'</text:p></table:table-cell>';
      });
      return odf?"<table:table-row>"+values.join("")+"</table:table-row>":values.join(sep);
    });
    return odf?'<table:table table:name="'+escapeXml(attrs.name)+'">'+lines.join("")+'</table:table>':lines.join("\r\n");
  });
  return odf?packageOdf("spreadsheet",sheets.join("")):encodeFile(sheets[0]);
}
function sceneFile(nodes,ext) {
  const pages=new Map(), byId=new Map(nodes.map(n=>[n.id,n]));
  for(const n of nodes) if(!n.parent) pages.set(n.id,[]); else pages.get(n.parent)?.push(n);
  need(ext!=="svg"||pages.size===1,"unsupported");
  const body=Array.from(pages,([id,items])=>{
    const name=escapeXml(byId.get(id).attrs.name);
    const parts=items.map(({attrs:a,id,kind,text})=>{
      const [x,y]=(a.at??"0,0").split(",").map(Number), [w,h]=(a.size??"100,40").split(",").map(Number), label=escapeXml(text);
      const edge=kind==="connector";
      if(ext==="odp") return '<draw:frame svg:x="'+x+'pt" svg:y="'+y+'pt" svg:width="'+w+'pt" svg:height="'+h+'pt"><draw:text-box><text:p>'+label+'</text:p></draw:text-box></draw:frame>';
      if(ext==="drawio") {
        const ends=edge?'edge="1" source="'+escapeXml(a.from)+'" target="'+escapeXml(a.to)+'"':'vertex="1"';
        return '<mxCell parent="1" id="'+escapeXml(id)+'" value="'+label+'" '+ends+'><mxGeometry as="geometry" x="'+x+'" y="'+y+'" width="'+w+'" height="'+h+'"/></mxCell>';
      }
      if(edge) {
        const point=key=>(byId.get(key)?.attrs.at??key??"0,0").split(",").map(Number);
        const [x1,y1]=point(a.from),[x2,y2]=point(a.to);
        return '<line stroke="#333" x1="'+x1+'" y1="'+y1+'" x2="'+x2+'" y2="'+y2+'" aria-label="'+label+'"/>';
      }
      return '<g data-maktab="labelled-box"><rect x="'+x+'" y="'+y+'" width="'+w+'" height="'+h+'" fill="'+escapeXml(a.fill??"#ffffff")+'" stroke="#333"/><text x="'+x+'" y="'+(y+16)+'">'+label+'</text></g>';
    }).join("");
    if(ext==="odp") return '<draw:page draw:name="'+name+'" draw:master-page-name="Default">'+parts+'</draw:page>';
    return ext==="svg"?parts:'<diagram name="'+name+'"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>'+parts+'</root></mxGraphModel></diagram>';
  }).join("");
  if(ext==="odp") return packageOdf("presentation",body);
  return encodeFile(ext==="svg"?'<svg xmlns="http://www.w3.org/2000/svg">'+body+'</svg>':"<mxfile>"+body+"</mxfile>");
}
export const formats={nosos:["odt","md","txt"],jadawel:["ods","csv","tsv"],shara2e7:["odp"],rosoom:["drawio","svg"],wathaeq:["xfdf","md"]};
export function exportFile(view,threads,ext,profile="preserve") {
  if(ext==="json") return encodeFile(write(view,profile==="clean-copy"?[]:threads));
  need(formats[view.app]?.includes(ext),"unsupported");
  const nodes=view.list();
  if(view.app==="nosos") return wordsFile(nodes,ext);
  if(view.app==="jadawel") return gridFile(nodes,ext);
  if(view.app!=="wathaeq") return sceneFile(nodes,ext);
  const pages=new Map(nodes.filter(n=>!n.parent).map((n,i)=>[n.id,{i,height:Number(n.attrs.size?.split(",")[1]??842)}]));
  const notes=nodes.filter(n=>n.parent).map(({kind,parent,attrs,text})=>{
    const {i:page,height}=pages.get(parent);
    if(ext==="md") return "## "+(page+1)+"\n\n"+text;
    const highlight=kind==="highlight", tag=highlight?"highlight":"text";
    const boxes=(attrs.areas??attrs.at??"0,0").split(";").map(area=>area.split(",").map(Number));
    const coords=boxes.flatMap(([x,y,w=20,h=20])=>[x,height-y,x+w,height-y,x,height-y-h,x+w,height-y-h]);
    const rect=[coords[0],coords[5],coords[2],coords[1]];
    return "<"+tag+' page="'+page+'" rect="'+rect.join(",")+'"'+(highlight?' coords="'+coords.join(",")+'"':"")+
      (attrs.color?' color="'+escapeXml(attrs.color)+'"':"")+"><contents>"+escapeXml(text)+"</contents></"+tag+">";
  });
  return encodeFile(ext==="md"?notes.join("\n\n"):'<xfdf xmlns="http://ns.adobe.com/xfdf/"><annots>'+notes.join("")+'</annots></xfdf>');
}

/** Use the same visible-content writers locally, without joining or creating a room.
 * The format that the file already has gives the whole file, also what it hides. The panel says so. */
export async function convertLocal(bytes,ending,ext) {
  if(ending===ext) return bytes;
  const doc=await read(bytes,ending);
  need(doc.app!=="wathaeq","unsupported"); // PDF notes require the annotation worker.
  return exportFile({app:doc.app,list:()=>doc.nodes.map(({ref,attrs={},...node})=>({...node,id:ref,attrs}))},[],ext);
}

// ---- Visio ----
// Only foreground shapes, their text and glue. Never inspect comments, properties or masters.
async function visio(zip) {
  const document=[...(await relations(zip,"")).values()].find(r=>r.type==="document")?.path??"visio/document.xml";
  const path=[...(await relations(zip,document)).values()].find(r=>r.type==="pages")?.path??"visio/pages/pages.xml";
  const pages=xml(await zip.text(path)), links=await relations(zip,path), nodes=[];
  const unit=n=>String(Math.round(n*9600)/100);
  const cell=(node,key,otherwise=0)=>Number(node?.all("Cell").find(c=>c.attrs.N===key)?.attrs.V??otherwise);
  for(const page of pages.all("Page")) {
    if(["1","true"].includes(page.attrs.Background)) continue;
    const ref="page-"+page.attrs.ID, sheet=page.one("PageSheet"), height=cell(sheet,"PageHeight",11);
    nodes.push({ref,kind:"page",attrs:{name:page.attrs.Name??ref,size:pair(unit(cell(sheet,"PageWidth",8.5)),unit(height))}});
    const id=Object.entries(page.one("Rel")?.attrs??{}).find(([key])=>key.endsWith(":id"))?.[1];
    const contents=xml(await zip.text(links.get(id)?.path));
    const glue=new Map();
    for(const {attrs:a} of contents.one("Connects")?.all("Connect")??[]) glue.set(a.FromSheet+":"+a.FromCell,ref+"."+a.ToSheet);
    const edges=[];
    for(const shape of contents.one("Shapes")?.all("Shape")??[]) {
      if(shape.attrs.Del==="1") continue;
      const id=shape.attrs.ID, item={ref:ref+"."+id,parent:ref,text:shape.one("Text")?.words.replace(/\n$/,"")??""};
      if(shape.all("Cell").some(c=>c.attrs.N==="BeginX")) {
        const end=key=>glue.get(id+":"+key+"X")??pair(unit(cell(shape,key+"X")),unit(height-cell(shape,key+"Y")));
        edges.push({...item,kind:"connector",attrs:{from:end("Begin"),to:end("End")}});
      } else {
        const w=cell(shape,"Width"), h=cell(shape,"Height");
        nodes.push({...item,kind:"node",attrs:{at:pair(unit(cell(shape,"PinX")-w/2),unit(height-cell(shape,"PinY")-h/2)),size:pair(unit(w),unit(h))}});
      }
    }
    nodes.push(...edges);
  }
  need(nodes.length);
  return {app:"rosoom",nodes};
}

// ---- Immutable genesis and native export ----
export const nativeFormats={nosos:"docx",jadawel:"xlsx",shara2e7:"pptx",rosoom:"vsdx",wathaeq:"pdf"};
const office="application/vnd.openxmlformats-officedocument.";
const mainTypes={docx:office+"wordprocessingml.document.main+xml",xlsx:office+"spreadsheetml.sheet.main+xml",
  pptx:office+"presentationml.presentation.main+xml",vsdx:"application/vnd.ms-visio.drawing.main+xml"};
const digest=async bytes=>Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256",bytes)),v=>v.toString(16).padStart(2,"0")).join("");

async function inventory(bytes,format,zip) {
  if(format==="pdf") {
    need(latin(bytes.subarray(0,5))==="%PDF-" && latin(bytes.slice(-1024)).includes("%%EOF"));
    return [];
  }
  need(Object.hasOwn(mainTypes,format) && new DataView(bytes.buffer,bytes.byteOffset).getUint32(0,true)===0x04034b50);
  const types=xml(await zip.text("[Content\x5fTypes].xml"));
  const defaults=new Set(types.all("Default").map(n=>n.attrs.Extension.toLowerCase()));
  const explicit=new Set(types.all("Override").map(n=>n.attrs.PartName));
  for(const part of zip.names) if(part!=="[Content\x5fTypes].xml" && !part.endsWith("/"))
    need(explicit.has("/"+part) || defaults.has(part.split(".").at(-1).toLowerCase()));
  const root=await relations(zip,""), kind=format==="vsdx"?"document":"officeDocument";
  const mainPart=[...root.values()].find(r=>r.type===kind)?.path;
  need(mainPart && zip.has(mainPart) && types.name==="Types" &&
    types.all("Override").some(({attrs})=>attrs.PartName==="/"+mainPart && attrs.ContentType===mainTypes[format]));
  // Follow package-local relationships only. External references are never fetched.
  for(const path of zip.names.filter(path=>path.endsWith(".rels"))) {
    const part=path.replace(/(^|\/)\x5frels\//,"$1").slice(0,-5);
    const links=part?await relations(zip,part):root;
    for(const link of links.values()) need(zip.has(link.path) || zip.has(decodeURI(link.path)));
  }
  return zip.names.sort();
}

/** The same parts, each unpacked only once however often it is read. So a second look costs nothing of the budget. */
function keeping(zip) {
  const texts=new Map();
  return {...zip,async text(name) {
    if(!texts.has(name)) texts.set(name,await zip.text(name));
    return texts.get(name);
  }};
}
/** The same manifest is reconstructed on upload and download. Only its hash goes in SQL.
 * It binds the original, package inventory and native references of the visible genesis. */
async function describeSource(bytes,format,expected,maxInflatedBytes) {
  need(bytes.length<=25e6,"413");
  const sha256=await digest(bytes);
  if(expected) need(expected.get("source-sha256")===sha256 && expected.get("import-profile")==="native-review","integrity");
  const once=format==="pdf"?null:unzip(bytes,maxInflatedBytes);
  // Only a workbook may have to be read by the older rules as well.
  const zip=expected && format==="xlsx"?keeping(once):once;
  const parts=await inventory(bytes,format,zip);
  const manifestOf=async doc=>{
    const visible=await digest(encodeFile(JSON.stringify(doc)));
    return digest(encodeFile(JSON.stringify({version:1,format,sha256,size:bytes.length,parts,visible})));
  };
  // The digest that the older rules give for this very file is the only proof that it was shared under them.
  const refuse=async()=>{
    const older=format==="xlsx" && await xlsx(zip,true).then(manifestOf).catch(error=>{
      // The first look may have stopped before the largest part.
      if(error.message==="too_large") throw error;
      return null;
    });
    throw Error(older && expected.get("manifest-digest")===older?"outdated":"integrity");
  };
  const doc=await read(bytes,format,zip,maxInflatedBytes).catch(error=>{
    if(expected && ["hidden","unclear"].includes(error.message)) return refuse();
    throw error;
  });
  const manifest=await manifestOf(doc);
  if(expected && expected.get("manifest-digest")!==manifest) await refuse();
  return {doc,source:{bytes,format,sha256,manifest}};
}
export function inspectSource(bytes,headers,maxInflatedBytes=MOST.bytes) {
  return describeSource(bytes,headers.get("source-format"),headers,maxInflatedBytes);
}
export async function nativeSource(bytes,format) {
  const {source}=await describeSource(bytes,format);
  return {method:"POST",body:bytes,headers:{"content-type":"application/octet-stream","import-profile":"native-review",
    "source-sha256":source.sha256,"source-format":format,"manifest-digest":source.manifest}};
}

const sorted=attrs=>Object.entries(attrs).sort(([a],[b])=>a<b?-1:a>b?1:0);
const marks=node=>(node.runs??[]).map(r=>[r.text,sorted(r.marks??{})]);
const equal=(a,b)=>JSON.stringify(a)===JSON.stringify(b);
function visibleNodes(list) {
  const refs=new Map(list.map(n=>[n.id,n.attrs.ref??n.id]));
  need(new Set(refs.values()).size===list.length,"loss");
  return list.map(({id,parent,attrs:{ref,...attrs},kind,text="",runs})=>{
    for(const key of ["from","to"]) if(refs.has(attrs[key])) attrs[key]=refs.get(attrs[key]);
    return {kind,ref:ref??id,parent:refs.get(parent),attrs,text,runs};
  });
}
function sameNode(before,now) {
  return before.kind===now.kind && before.ref===now.ref && before.parent===now.parent &&
    (before.text??"")===now.text && equal(sorted(before.attrs??{}),sorted(now.attrs)) && equal(marks(before),marks(now));
}

/** Re-read the actual package independently of the worker. Native IDs may be reassigned.
 * A formula that the original hides must still be there and hidden. Its result may be a new one. */
export async function verifyNative(bytes,format,list,hidden=new Map()) {
  const zip=format==="pdf"?null:unzip(bytes);
  await inventory(bytes,format,zip);
  const doc=await read(bytes,format,zip).catch(error=>{ throw ["hidden","unclear"].includes(error.message)?Error("changed"):error; });
  for(const [place,formula] of hidden) need(doc.hidden?.get(place)===formula,"changed");
  const semantic=nodes=>nodes.filter(n=>format!=="pdf" || n.kind==="page").map(({kind,text,attrs={}},i)=>{
    if(kind==="sheet") return [kind,attrs.name,sorted(attrs).filter(([key])=>key.startsWith("c:") && !hidden.has(i+" "+key))];
    if(kind==="page" && format==="pdf") return [kind,attrs.size];
    if(kind==="slide") return [kind,attrs.hidden==="true"];
    return [kind,text??""];
  });
  need(equal(semantic(doc.nodes),semantic(list)),"changed");
}

// A fresh document contains only empty paragraphs and table cells. Nosos fills
// them using the same text and format operations as a preserved document.
export function emptyWord(nodes) {
  const ns="http://schemas.openxmlformats.org/";
  const body=[];
  for(let i=0;i<nodes.length;i++) {
    const n=nodes[i];
    if(n.kind!=="table") {
      need(n.kind!=="cell");
      body.push(n.attrs.dir==="rtl"?"<w:p><w:pPr><w:bidi/></w:pPr></w:p>":"<w:p/>");
      continue;
    }
    const rows=[];
    let row, width=0;
    while(nodes[i+1]?.kind==="cell") {
      const next=nodes[++i].attrs.row;
      if(!rows.length || row!==next) rows.push(0);
      row=next;
      width=Math.max(width,++rows[rows.length-1]);
    }
    if(!rows.length) continue;
    body.push("<w:tbl><w:tblPr/><w:tblGrid>","<w:gridCol/>".repeat(width),"</w:tblGrid>");
    for(const cells of rows) body.push("<w:tr>","<w:tc><w:p/></w:tc>".repeat(cells),"</w:tr>");
    body.push("</w:tbl>");
  }
  return archive({
    "[Content\x5fTypes].xml":'<Types xmlns="'+ns+'package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="'+mainTypes.docx+'"/></Types>',
    "\x5frels/.rels":'<Relationships xmlns="'+ns+'package/2006/relationships"><Relationship Id="rId1" Type="'+ns+'officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>',
    "word/document.xml":'<w:document xmlns:w="'+ns+'wordprocessingml/2006/main"><w:body>'+body.join("")+"</w:body></w:document>",
  });
}

async function words(worker,before,nodes) {
  let block=-1;
  for(const [i,node] of nodes.entries()) {
    const old=before?.[i], {kind,attrs,text}=node;
    if(old) need(old.ref===node.ref && old.kind===kind && old.parent===node.parent && equal(sorted(old.attrs??{}),sorted(attrs)),"loss");
    if(kind!=="cell") block++;
    if(kind==="table") continue;
    const cell=kind==="cell"?[block,+attrs.row,+attrs.col]:null, at=cell?0:block;
    const prev=old?.text??"";
    if(text!==prev) {
      // Byte ranges in the worker, code points in the live view.
      const left=[...prev], right=[...text];
      let start=0, tail=0;
      while(start<left.length && left[start]===right[start]) start++;
      while(tail<Math.min(left.length,right.length)-start && left.at(-1-tail)===right.at(-1-tail)) tail++;
      const byte=n=>encodeFile(left.slice(0,n).join("")).length;
      await worker.text(cell,at,byte(start),byte(left.length-tail),right.slice(start,right.length-tail).join(""));
    }
    if(!equal(marks(old??{}),marks(node))) {
      let start=0;
      for(const run of node.runs??[{text}]) {
        const end=start+encodeFile(run.text).length;
        if(end>start) await worker.style(cell,at,start,end,run.marks??{});
        start=end;
      }
    }
  }
  need(!before || before.length===nodes.length,"loss");
}
async function cells(worker,before,nodes,hidden) {
  need(before.length===nodes.length,"loss");
  for(const [sheet,node] of nodes.entries()) {
    const old=before[sheet], attrs=node.attrs;
    need(old.ref===node.ref,"loss");
    for(const key of new Set([...Object.keys(old.attrs),...Object.keys(attrs)])) {
      if(old.attrs[key]===attrs[key]) continue;
      // Whoever edited this cell saw a result, not that a formula would be lost.
      need(key.startsWith("c:") && !hidden.has(sheet+" "+key),"loss");
      const [,row,col]=key.split(":");
      await worker.cell(sheet,+row,+col,attrs[key]??"");
    }
  }
}

async function scene(worker,before,nodes,deck) {
  const pages=nodes.filter(n=>!n.parent), originals=before.filter(n=>!n.parent);
  let native=await worker.scene(false);
  need(native.length===originals.length,"loss");
  const byRef=new Map(originals.map((n,i)=>[n.ref,native[i]]));
  // Resolve changes against the immutable page order before adding or removing slides.
  if(deck) {
    const kept=pages.map(p=>p.ref).filter(ref=>byRef.has(ref));
    need(equal(originals.map(p=>p.ref).filter(ref=>kept.includes(ref)),kept),"loss");
    for(const [i,page] of pages.entries()) if(!byRef.has(page.ref)) {
      need(i>0,"loss");
      const prior=byRef.get(pages[i-1].ref).slide;
      await worker.insertSlide(prior);
      native=await worker.scene(false);
      byRef.set(page.ref,native[native.findIndex(n=>n.slide===prior)+1]);
    }
    for(const old of originals) if(!pages.some(p=>p.ref===old.ref)) await worker.deleteSlide(byRef.get(old.ref).slide);
  } else need(equal(originals.map(n=>n.ref),pages.map(n=>n.ref)),"loss");
  for(const page of pages) {
    const info=byRef.get(page.ref), old=originals.find(n=>n.ref===page.ref);
    if(old) for(const key of new Set([...Object.keys(old.attrs),...Object.keys(page.attrs)]))
      need(key==="hidden" || page.attrs[key]===old.attrs[key],"loss");
    if(deck && page.attrs.hidden!==old?.attrs?.hidden) await worker.hide(info.slide,page.attrs.hidden==="true");
    const source=before.filter(n=>n.parent===page.ref), items=nodes.filter(n=>n.parent===page.ref);
    const changes=new Map(items.map(n=>[n.ref,n]));
    const known=new Set(source.map(n=>n.ref));
    need(equal(source.filter(n=>changes.has(n.ref)).map(n=>n.ref),items.filter(n=>known.has(n.ref)).map(n=>n.ref)),"loss");
    need(info.items.length===source.length,"loss");
    for(const [i,prev] of source.entries()) {
      const now=changes.get(prev.ref), item=info.items[i];
      changes.delete(prev.ref);
      if(now && sameNode(prev,now)) continue;
      need(item.kind===prev.kind && item.text===(prev.text??""),"loss");
      if(!now) {await worker.remove(item.target);continue;}
      const a=now.attrs, b=prev.attrs;
      for(const key of new Set([...Object.keys(a),...Object.keys(b)]))
        need(a[key]===b[key] || ["at","size","angle","dir"].includes(key),"loss");
      if(now.text!==prev.text || a.dir!==b.dir) await worker.label(item.target,now.text,a.dir);
      if(a.at!==b.at || a.size!==b.size) await worker.resize(item.target,rect(a));
      if(a.angle!==b.angle) await worker.rotate(item.target,Number(a.angle??0));
    }
    for(const n of changes.values()) {
      need(n.kind!=="connector","loss");
      await worker.add(info,rect(n.attrs),n.text,n.attrs.dir==="rtl",n.attrs.shape);
    }
  }
}
const rect=a=>(a.at+","+a.size).split(",").map(Number);
function checkNotes(bytes,notes) {
  const found=xml(decoder.decode(bytes)).one("annots");
  const describe=root=>root.kids.filter(n=>n.attrs).map(n=>{
    const bounds=(n.attrs.coords??n.attrs.rect).split(",").map(value=>Math.round(Number(value)*100));
    return JSON.stringify([n.name,n.attrs.page,bounds,n.one("contents")?.words??""]);
  });
  const got=describe(found);
  for(const expected of describe(xml(notes).one("annots"))) {
    const i=got.indexOf(expected);
    need(i>=0,"changed");
    got.splice(i,1);
  }
}

/** Freeze the projection before the first await. A clean copy has no path to the source. */
export async function exportNative(view,format,{profile,source}={}) {
  const {app,revision}=view;
  const preserve=profile==="preserve-source" || profile==="preserve";
  need(nativeFormats[app]===format && (preserve || profile==="clean-copy" && format!=="pdf"),"unsupported");
  if(preserve) need(typeof source==="function","unsupported");
  const list=structuredClone(view.list());
  // A cell-less table has no visible content. Omit it from block indices and verification too.
  const projected=app==="nosos" && profile==="clean-copy"?
    list.filter((n,i)=>n.kind!=="table" || list[i+1]?.kind==="cell"):list;
  const nodes=visibleNodes(projected);
  let before, hidden, input, from=format;
  if(preserve) {
    const response=await source();
    if(format==="pdf") need(response?.ok && response.headers.get("source-format")==="pdf" &&
      response.headers.get("source-sha256") && response.headers.get("manifest-digest"),"unsupported");
    else need(response?.ok,String(response?.status));
    input=new Uint8Array(await response.arrayBuffer());
    if(format==="pdf") need(input.length,"unsupported");
    const {doc,source:meta}=await inspectSource(input,response.headers);
    need(doc.app===app && meta.format===format,"integrity");
    before=doc.nodes;
    hidden=doc.hidden;
    if(app==="wathaeq" && revision) need(revision===meta.sha256,"integrity");
    if(app==="wathaeq") {
      const pages=nodes.filter(n=>n.kind==="page");
      need(before.length===pages.length && before.every((n,i)=>sameNode(n,pages[i])),"loss");
    }
    if(before.length===nodes.length && before.every((n,i)=>sameNode(n,nodes[i]))) return input;
  } else if(app==="nosos") input=emptyWord(nodes);
  else {
    from={jadawel:"ods",shara2e7:"odp",rosoom:"drawio"}[app];
    input=exportFile({app,list:()=>list},[],from);
  }
  const notes=app==="wathaeq" && nodes.some(n=>n.parent) && decoder.decode(exportFile({app,list:()=>list},[],"xfdf"));
  const out=await engine(app,from,input,async worker=>{
    if(app==="nosos") await words(worker,before,nodes);
    if(app==="jadawel" && before) await cells(worker,before,nodes,hidden);
    if(app==="shara2e7" || app==="rosoom") {
      if(before) await scene(worker,before,nodes,app==="shara2e7");
      else await worker.scene(true);
    }
    if(notes) await worker.annotate(notes);
    if(before && (app==="shara2e7" || app==="rosoom")) await worker.checkLosses();
    return worker.export(format);
  });
  if(notes) need(out.length>input.length && input.every((byte,i)=>out[i]===byte),"changed");
  // A fresh worker and a separate package reader must agree before publication.
  await engine(app,format,out,async worker=>{
    if(app==="wathaeq") {
      need(worker.blocks===nodes.filter(n=>!n.parent).length,"changed");
      if(notes) checkNotes(await worker.export("xfdf"),notes);
    }
  });
  await verifyNative(out,format,projected,hidden);
  return out;
}
