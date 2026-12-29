// What is in an open file, as the first version of a shared document: every paragraph, cell,
// formula, shape, connector and page. Only what is on the page is read. Speaker notes, comments,
// properties, macros and what was deleted under tracked changes stay in the file.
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
export function unzip(bytes) {
  const view=new DataView(bytes.buffer,bytes.byteOffset,bytes.byteLength), files=new Map();
  let end=bytes.length-22;
  while(end>=0 && end>bytes.length-65600 && view.getUint32(end,true)!==0x06054b50) end--;
  need(end>=0 && view.getUint32(end,true)===0x06054b50);
  const count=view.getUint16(end+10,true);
  need(count<=MOST.entries,"too_large");
  let at=view.getUint32(end+16,true);
  for(let i=0;i<count;i++) {
    need(at+46<=bytes.length && view.getUint32(at,true)===0x02014b50);
    const name=view.getUint16(at+28,true);
    files.set(decoder.decode(bytes.subarray(at+46,at+46+name)).replace(/^\//,""),{flags:view.getUint16(at+8,true),method:view.getUint16(at+10,true),
      size:view.getUint32(at+20,true),start:view.getUint32(at+42,true)});
    at+=46+name+view.getUint16(at+30,true)+view.getUint16(at+32,true);
  }
  let left=MOST.bytes;
  return {names:[...files.keys()],has:name=>files.has(name),async text(name) {
    const file=files.get(name);
    need(file && !(file.flags&1) && file.start+30<=bytes.length);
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
/** A small XML reader. Names lose their prefix, and there are no document types to expand. */
export function xml(source) {
  const root=new Node("",{}), open=[root];
  const tag=/<(?:!--[\s\S]*?--|\?[\s\S]*?\?|!\[CDATA\[([\s\S]*?)\]\]|!DOCTYPE[^>[]*(?:\[[\s\S]*?\])?\s*|(\/?)([^\s\/>]+)((?:\s+[^\s=>\/]+\s*=\s*(?:"[^"]*"|'[^']*'))*)\s*(\/?))>/g;
  let last=0;
  for(let found;(found=tag.exec(source));last=tag.lastIndex) {
    const [,data,close,full,attributes,empty]=found, top=open.at(-1);
    if(found.index>last) top.kids.push(plain(source.slice(last,found.index)));
    if(data!==undefined) top.kids.push(data);
    if(!full) continue;
    const name=full.slice(full.indexOf(":")+1);
    if(close){ need(open.length>1 && top.name===name); open.pop(); continue; }
    const attrs={};
    if(attributes) for(const [,key,,double,single] of attributes.matchAll(/([^\s=]+)\s*=\s*("([^"]*)"|'([^']*)')/g)) attrs[key]=plain(double??single);
    const node=new Node(name,attrs);
    top.kids.push(node);
    if(!empty){ need(open.length<500); open.push(node); }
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
  for(const {attrs} of xml(await zip.text(name)).all("Relationship")) {
    if(attrs.TargetMode==="External") continue;
    // A target is meant from the folder of its part.
    const path=attrs.Target.startsWith("/")?[]:part.slice(0,at).split("/");
    for(const step of attrs.Target.split("/")) if(step==="..") path.pop(); else if(step && step!==".") path.push(step);
    out.set(attrs.Id,{path:path.join("/"),type:attrs.Type.split("/").pop()});
  }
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
        if(part.name==="p") out.push(...runs(part)); else out.push({text:part.all("tr").map(tr=>tr.all("tc").map(tc=>text(tc).map(r=>r.text).join("")).join("\t")).join("\n"),marks:{}});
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
async function xlsx(zip) {
  const part=await main(zip,"xl/workbook.xml"), book=xml(await zip.text(part)), links=await relations(zip,part);
  const find=type=>[...links.values()].find(link=>link.type===type)?.path;
  const words=find("sharedStrings") && zip.has(find("sharedStrings"))?xml(await zip.text(find("sharedStrings"))).all("si"):[];
  // Without the reading aids over East Asian words.
  const say=node=>node.name==="rPh"?"":node.name==="t"?node.words:node.kids.map(kid=>typeof kid==="string"?"":say(kid)).join("");
  const styles=find("styles") && zip.has(find("styles"))?xml(await zip.text(find("styles"))):undefined;
  const codes=new Map((styles?.one("numFmts")?.kids??[]).filter(kid=>kid.attrs).map(({attrs})=>[Number(attrs.numFmtId),attrs.formatCode]));
  const dated=(styles?.one("cellXfs")?.all("xf")??[]).map(({attrs})=>{ const id=Number(attrs.numFmtId); return DATES.has(id) || codes.has(id) && isDate(codes.get(id)); });
  const since1904=["1","true"].includes(book.one("workbookPr")?.attrs.date1904), nodes=[];
  for(const {attrs:sheet} of book.one("sheets").all("sheet")) {
    const link=links.get(sheet["r:id"]??Object.entries(sheet).find(([key])=>key.endsWith(":id"))?.[1]);
    if(link?.type!=="worksheet") continue;
    const page=xml(await zip.text(link.path)), attrs={name:sheet.name}, shared=new Map();
    if(["1","true"].includes(page.one("sheetViews","sheetView")?.attrs.rightToLeft)) attrs.dir="rtl";
    let row=-1;
    for(const line of page.one("sheetData")?.all("row")??[]) {
      row=line.attrs.r?Number(line.attrs.r)-1:row+1;
      let col=-1;
      for(const cell of line.all("c")) {
        const place=/^([A-Z]{1,3})\d+$/.exec(cell.attrs.r??"");
        col=place?column(place[1]):col+1;
        const {t}=cell.attrs, raw=cell.one("v")?.words??"", formula=cell.one("f");
        let value=t==="s"?words[Number(raw)]?say(words[Number(raw)]):"":t==="inlineStr"?say(cell.one("is")):t==="b"?(raw==="1"?"TRUE":"FALSE"):
          raw && !t && dated[Number(cell.attrs.s)]?date(raw,since1904):raw;
        if(formula) {
          let text=formula.words;
          const {si}=formula.attrs;
          if(formula.attrs.t==="shared" && text) shared.set(si,{text,row,col});
          else if(formula.attrs.t==="shared" && shared.has(si)){ const from=shared.get(si); text=shift(from.text,row-from.row,col-from.col); }
          if(text) value="="+text;
        } else if((t==="s" || t==="inlineStr" || t==="str") && /^[=']/.test(value)) value="'"+value;
        if(value!=="") attrs["c:"+row+":"+col]=value;
      }
    }
    nodes.push({ref:sheet.sheetId,kind:"sheet",attrs});
  }
  return {app:"jadawel",nodes};
}
function csv(text) {
  const first=text.slice(0,text.indexOf("\n")+1 || undefined), attrs={name:"Sheet1"};
  const comma=[",",";","\t"].sort((a,b)=>first.split(b).length-first.split(a).length)[0];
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
async function pdf(bytes) {
  const file=latin(bytes);
  let objects=file, left=MOST.bytes;
  for(const found of file.matchAll(/\/Type\s*\/ObjStm\b[^]*?stream\r?\n/g)) {
    const start=found.index+found[0].length, end=file.indexOf("endstream",start);
    if(end<0 || !/\/FlateDecode/.test(found[0])) continue;
    try { const text=await inflate(bytes.subarray(start,end).slice(),"deflate",left); left-=text.length; objects+="\n"+latin(text); } catch { /* A damaged part has no pages for us. */ }
  }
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
export async function read(bytes,ending) {
  const text=()=>decoder.decode(bytes);
  if(ending==="docx") return docx(unzip(bytes));
  if(ending==="xlsx") return xlsx(unzip(bytes));
  if(ending==="pptx") return pptx(unzip(bytes));
  if(ending==="pdf") return pdf(bytes);
  if(ending==="csv") return csv(text());
  if(["drawio","mktb"].includes(ending) && /^\s*(<\?xml[^>]*>\s*)?<mx/.test(text().slice(0,300).replace(/^\ufeff/,""))) return drawio(text());
  if(ending==="txt" || ending==="md") return {app:"nosos",nodes:text().split(/\r?\n/).map((line,i)=>({ref:String(i),kind:"paragraph",text:line}))};
  if(ending==="json") {
    const {maktab,app,nodes,revision}=JSON.parse(text());
    need(maktab===1 && Array.isArray(nodes),"unsupported");
    return {app,nodes,revision};
  }
  throw Error("unsupported");
}
