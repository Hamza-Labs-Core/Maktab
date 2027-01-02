// How a shared document looks and is edited: paragraphs, a sheet, or a page with things on it.
// Each view is {root, patch(changes), show(anchor), boxes(target,start), role(), freeze()}. It
// writes through `ctx` and redraws only what changed. `ctx` is {session, view(), node(id),
// edits(), look(anchor), write(change), marks()}.
import { cellNumber, cellPlace, difference } from "./live-document.mjs";
import { letters } from "./live-files.mjs";

export const tr=(en,ar)=>document.documentElement.lang==="ar"?ar:en;
export const el=(tag,words,cls)=>{
  const node=document.createElement(tag);
  if(words) node.textContent=words;
  if(cls) node.className=cls;
  return node;
};
export const action=(words,fn,pressed)=>{
  const button=el("button",words,"btn btn-secondary");
  button.type="button";
  button.onclick=fn;
  if(pressed!==undefined) button.setAttribute("aria-pressed",String(pressed));
  return button;
};
export const input=(name,type="text")=>{
  const field=el("input");
  field.type=type;
  field.placeholder=name;
  field.setAttribute("aria-label",name);
  return field;
};
/** A field with its name beside it. */
const named=(name,type)=>{ const box=el("label",name), field=input(name,type); field.placeholder=""; box.append(field); return {box,field}; };
export const color=session=>"live-c"+parseInt(session.slice(0,2),16)%6;

// The page counts UTF-16 units, the document whole characters.
export const scalars=(text,units)=>[...text.slice(0,units)].length;
export const units=(text,chars)=>[...text].slice(0,chars).join("").length;
/** Where a caret is after others changed the text around it. */
export function carry(at,steps) {
  for(const {pos,remove,insert} of steps) if(pos<at) at=Math.max(pos,at-remove)+insert.length;
  return at;
}

const FORMATS=["bold","italic","underline","link"];
/** One text. */
function words(ctx,id,label) {
  const root=el("div",null,"live-words"), area=el("textarea"), shade=el("div");
  root.append(area,shade);
  shade.setAttribute("aria-hidden","true");
  area.rows=1;
  area.dataset.id=id;
  area.setAttribute("aria-label",label);
  let composing=null;
  // The same text behind the field gives it its height, and shows the formatting of single
  // words while nobody types there.
  const paint=()=>{
    const node=ctx.node(id), runs=node?.runs??[], looks=runs.map(({marks})=>FORMATS.filter(key=>marks?.[key]).map(key=>"live-"+key).join(" "));
    const mixed=new Set(looks).size>1 && area.value===node.text;
    root.className="live-words"+(mixed?" live-mixed":looks.length?" "+looks[0]:"");
    shade.replaceChildren(...mixed?runs.map(({text},i)=>el("span",text,looks[i])):[area.value],"\u200b");
  };
  const range=()=>({start:scalars(area.value,area.selectionStart),end:scalars(area.value,area.selectionEnd)});
  const look=()=>ctx.look({target:id,...range()});
  // What cannot be written does not stay on the screen as if it were.
  const send=()=>{ paint(); if(!area.readOnly && !composing && !ctx.write(model=>model.edit(id,area.value))) update(); };
  // What others write waits for the end of a word that is being composed. Only then is it one.
  area.addEventListener("compositionstart",()=>{ composing??=ctx.session.hold(); });
  const composed=()=>{ if(!composing) return; const go=composing; composing=null; send(); go(); };
  area.addEventListener("compositionend",composed);
  area.addEventListener("blur",composed);
  area.addEventListener("input",()=>{ send(); look(); });
  for(const event of ["select","keyup","click","focus"]) area.addEventListener(event,look);
  const update=()=>{
    const node=ctx.node(id), text=node?.text??"";
    area.readOnly=!ctx.edits();
    area.dir=shade.dir=node?.attrs.dir??"auto";
    if(composing) return;
    if(area.value===text) return paint();
    const before=area.value, steps=difference(before,text), {selectionDirection}=area;
    const [from,to]=[area.selectionStart,area.selectionEnd].map(at=>units(text,carry(scalars(before,at),steps)));
    area.value=text;
    paint();
    if(document.activeElement===area) area.setSelectionRange(from,to,selectionDirection);
  };
  return {root,area,update,range,select(start,end){ area.focus(); area.setSelectionRange(units(area.value,start),units(area.value,end)); }};
}
/** Other words in the same place. A click that has begun on a text is lost in Safari when the text is replaced.
    `nodeValue` is only ever text, where `data` is an address on some elements. */
export const reword=(node,words)=>{ if(node.firstChild) node.firstChild.nodeValue=words; else if(words) node.append(words); };
/** Give `box` exactly these children. An element that is moved loses the focus and a click that has
    begun, so what is gone goes first, and the others are put around the one with the focus. */
export function arrange(box,children) {
  const stay=new Set(children);
  for(const child of [...box.children]) if(!stay.has(child)) child.remove();
  let here=document.activeElement, next=null;
  while(here && here.parentNode!==box) here=here.parentNode;
  for(const child of [...children].reverse()) {
    if(child===here) while(here.nextElementSibling!==next) box.insertBefore(here.nextElementSibling,here);
    else if(child.parentNode!==box || child.nextElementSibling!==next) box.insertBefore(child,next);
    next=child;
  }
}
const numbers=text=>(text??"").split(",").map(Number);
const freeze=root=>{
  for(const field of root.querySelectorAll("textarea,input")) field.readOnly=true;
  for(const button of root.querySelectorAll("button,select")) button.disabled=true;
};

// ---- Paragraphs and tables ----
function text(ctx) {
  const root=el("div",null,"live-doc"), tools=el("div",null,"live-tools"), page=el("div",null,"live-text"), blocks=new Map();
  tools.setAttribute("role","toolbar");
  root.append(tools,page);
  let limit=300;
  const more=action(tr("Show more","عرض المزيد"),()=>{ limit+=300; draw(); });
  const top=()=>ctx.view().children.get("")??[];
  const now=()=>{ const at=ctx.session.at, node=at && ctx.node(at.target); return node && {at,node}; };
  const focus=(id,at=0)=>{ draw(); blocks.get(id)?.select?.(at,at); };
  /** Lines in place of the selection. Each new one is a paragraph. */
  function put(id,{start,end},lines) {
    let made;
    if(ctx.write(model=>{ const out=model.insert(id,start,end,lines); made=out.id; return out.ops; })) focus(made,[...lines.at(-1)].length);
  }
  function paragraph(id) {
    const field=words(ctx,id,tr("Paragraph","فقرة")), {area}=field;
    area.addEventListener("keydown",event=>{
      if(event.isComposing || area.readOnly) return;
      if(event.key==="Enter" && !event.shiftKey){ event.preventDefault(); put(id,field.range(),["",""]); }
      else if(area.selectionStart===area.selectionEnd) {
        // At its end a paragraph goes on in the next one.
        const list=top(), at=area.selectionStart, start=!at && {Backspace:1,ArrowUp:1}[event.key], end=at===area.value.length && {Delete:1,ArrowDown:1}[event.key];
        const other=(start || end) && ctx.node(list[list.indexOf(id)+(start?-1:1)]);
        if(other?.kind!=="paragraph") return;
        event.preventDefault();
        const [first,second]=start?[other,ctx.node(id)]:[ctx.node(id),other], length=[...first.text].length;
        if(event.key.startsWith("Arrow")) return focus(other.id,start?length:0);
        if(ctx.write(model=>model.join(second.id))) focus(first.id,length);
      }
    });
    // Lines that are pasted become paragraphs.
    area.addEventListener("paste",event=>{
      const lines=event.clipboardData?.getData("text/plain").split(/\r?\n/)??[];
      if(lines.length<2 || area.readOnly) return;
      event.preventDefault();
      put(id,field.range(),lines);
    });
    const update=()=>{
      field.update();
      const {attrs}=ctx.node(id);
      field.root.style.textAlign=attrs.align??"start";
      field.root.classList.toggle("live-heading",/^(heading|title)/i.test(attrs.style??""));
      field.root.classList.toggle("live-item","list" in attrs);
    };
    return {...field,update};
  }
  function table(id) {
    const root=el("table"), fields=new Map();
    const update=()=>{
      const rows=new Map();
      for(const cell of (ctx.view().children.get(id)??[]).map(id=>ctx.node(id)))
        rows.set(+cell.attrs.row,[...rows.get(+cell.attrs.row)??[],cell]);
      arrange(root,[...rows].sort(([a],[b])=>a-b).map(([,cells])=>{
        const line=root.rows.namedItem("row-"+cells[0].id)??el("tr");
        line.id="row-"+cells[0].id;
        arrange(line,cells.sort((a,b)=>a.attrs.col-b.attrs.col).map(cell=>{
          if(!fields.has(cell.id)){ const field=words(ctx,cell.id,tr("Table cell","خلية جدول")), box=el("td"); box.append(field.root); fields.set(cell.id,{...field,box}); }
          fields.get(cell.id).update();
          return fields.get(cell.id).box;
        }));
        return line;
      }));
    };
    return {root,update,fields};
  }
  function draw(changed) {
    const list=top().slice(0,limit);
    for(const id of [...blocks.keys()]) if(!ctx.node(id)) blocks.delete(id);
    for(const id of list) {
      const fresh=!blocks.has(id), {kind}=ctx.node(id);
      if(fresh) blocks.set(id,kind==="table"?table(id):paragraph(id));
      if(fresh || !changed || changed.has(id)) blocks.get(id).update();
    }
    arrange(page,[...list.map(id=>blocks.get(id).root),...top().length>limit?[more]:[]]);
    ctx.marks();
  }
  /** Whether all of the selection looks like this. */
  const looks=(key,{at,node}={})=>{
    if(!at || at.start===at.end) return false;
    let from=0;
    return (node.runs??[{text:node.text}]).every(({text,marks})=>{ const to=from+[...text].length, out=from>=at.end || to<=at.start || !!marks?.[key]; from=to; return out; });
  };
  const formats=[["bold","Bold","غامق"],["italic","Italic","مائل"],["underline","Underline","تسطير"]].map(([key,en,ar])=>[key,action(tr(en,ar),()=>{
    const {at}=now()??{};
    if(at && at.start!==at.end && ctx.write(model=>model.format(at.target,at.start,at.end,key,!looks(key,now())))) looked();
  },false)]);
  const looked=()=>{ for(const [key,button] of formats) button.setAttribute("aria-pressed",String(looks(key,now()))); };
  const set=(attrs,only)=>()=>{ const found=now(); if(found && (!only || found.node.kind===only)) ctx.write(model=>model.set(found.node.id,typeof attrs==="function"?attrs(found.node):attrs)); };
  tools.append(...formats.map(([,button])=>button),
    ...[["start","Start","بداية"],["center","Center","وسط"],["end","End","نهاية"]].map(([align,en,ar])=>action(tr(en,ar),set({align},"paragraph"))),
    action(tr("Direction","الاتجاه"),set(node=>({dir:node.attrs.dir==="rtl"?"ltr":"rtl"}))),
    action(tr("Heading","عنوان"),set(node=>({style:/^heading/i.test(node.attrs.style??"")?null:"Heading1"}),"paragraph")),
    action(tr("Add paragraph","إضافة فقرة"),()=>{
      const at=now()?.node; let made;
      const after=at && (at.parent??at.id);
      ctx.write(model=>{ const out=model.create("paragraph",after?{after}:{}); made=out.id; return out.ops; });
      if(made) focus(made);
    }),
    action(tr("Delete paragraph","حذف الفقرة"),()=>{ const at=now()?.node; if(at) ctx.write(model=>model.remove(at.parent??at.id)); }));
  draw();
  return {root,editing:[tools],looked,
    patch({upserts,removed}) {
      const changed=new Set(upserts.flatMap(({id})=>[id,ctx.node(id)?.parent]));
      if(removed.length) for(const [id,block] of blocks) if(block.fields) changed.add(id);
      draw(changed);
    },
    all(){ draw(); },
    show({target,start,end}) {
      const id=ctx.node(target)?.parent??target, at=top().indexOf(id);
      if(at>=limit){ limit=at+50; draw(); }
      (blocks.get(id)?.fields?.get(target)??blocks.get(id))?.select?.(start,end);
    },
    boxes:id=>[blocks.get(id)?.root??[...blocks.values()].map(b=>b.fields?.get(id)?.box).find(Boolean)].filter(Boolean),
  };
}

// ---- Sheets ----
const ROWS=60, COLS=20;
export const cellName=(row,col)=>letters(col)+(row+1);
function sheet(ctx,busy) {
  const root=el("div",null,"live-doc live-sheet"), tabs=el("div",null,"live-tabs"), tools=el("div",null,"live-tools"), grid=el("table",null,"live-grid");
  tabs.setAttribute("role","tablist");
  grid.setAttribute("role","grid");
  grid.tabIndex=0;
  const where=input(tr("Cell","خلية")), value=input(tr("Value or formula","قيمة أو صيغة"));
  where.className="live-where"; where.dir="ltr"; value.dir="auto";
  const name=input(tr("Sheet name","اسم الورقة"));
  name.className="live-where";
  name.maxLength=200;
  const scroll=el("div",null,"live-scroll");
  scroll.append(grid);
  root.append(tabs,tools,scroll);
  // The same cells all the time: a click on one that is replaced meanwhile would be lost.
  const heading=scope=>{ const head=el("th"); head.scope=scope; return head; };
  const heads=Array.from({length:COLS},()=>heading("col")), lines=Array.from({length:ROWS},()=>({head:heading("row"),
    fields:Array.from({length:COLS},()=>{ const cell=el("td"); cell.dir="auto"; cell.setAttribute("role","gridcell"); return cell; })}));
  const line=(...parts)=>{ const row=el("tr"); row.append(...parts); return row; };
  grid.append(line(el("th"),...heads),...lines.map(({head,fields})=>line(head,...fields)));
  value.maxLength=32000/3|0;
  let id=ctx.view().children.get("")[0], row=0, col=0, top=0, left=0, typing=false;
  const cells=()=>ctx.node(id)?.attrs??{};
  const at=(r,c)=>cells()["c:"+r+":"+c]??"";
  const look=()=>ctx.look({target:id,start:cellNumber(row,col),end:cellNumber(row,col)});
  function go(r,c) {
    row=Math.max(0,Math.min(1048575,r)); col=Math.max(0,Math.min(16383,c));
    if(row<top || row>=top+ROWS) top=Math.max(0,row-10);
    if(col<left || col>=left+COLS) left=Math.max(0,col-3);
    typing=false;
    draw(); look();
    where.value=cellName(row,col);
  }
  const commit=()=>{
    // A document that has ended takes nothing any more. What was typed stays, for its writer.
    if(!typing || ctx.frozen) return;
    typing=false;
    put(value.value===""?null:value.value);
  };
  /** What is there already is written only if something older of this person would still replace it. */
  function put(next) {
    const key="c:"+row+":"+col, same=(next??"")===at(row,col);
    if(!same || ctx.outlasts?.(id,key,next)) ctx.write(model=>model.set(id,{[key]:next},same));
  }
  value.addEventListener("input",()=>{ typing=true; });
  value.addEventListener("change",commit);
  value.addEventListener("keydown",event=>{
    if(event.isComposing) return;
    if(event.key==="Enter"){ event.preventDefault(); commit(); go(row+1,col); }
    if(event.key==="Escape"){ event.stopPropagation(); event.preventDefault(); typing=false; draw(); grid.focus(); }
  });
  where.addEventListener("keydown",event=>{
    const found=event.key==="Enter" && /^\s*([a-z]{1,3})(\d{1,7})\s*$/i.exec(where.value);
    if(!found) return;
    event.preventDefault();
    commit();
    go(Number(found[2])-1,[...found[1].toUpperCase()].reduce((n,c)=>n*26+c.charCodeAt(0)-64,0)-1);
    grid.focus();
  });
  grid.addEventListener("click",event=>{ const cell=event.target.closest("td"); if(cell){ commit(); go(...cell.dataset.cell.split(",").map(Number)); grid.focus(); } });
  grid.addEventListener("dblclick",()=>value.focus());
  grid.addEventListener("keydown",event=>{
    const rtl=getComputedStyle(grid).direction==="rtl"?-1:1;
    const step={ArrowUp:[-1,0],ArrowDown:[1,0],ArrowLeft:[0,-rtl],ArrowRight:[0,rtl],PageUp:[-ROWS,0],PageDown:[ROWS,0],Enter:[0,0]}[event.key];
    if(step){ event.preventDefault(); if(event.key==="Enter") value.focus(); else { commit(); go(row+step[0],col+step[1]); } return; }
    if(!ctx.edits() || event.ctrlKey || event.metaKey || event.altKey) return;
    if(event.key==="Delete" || event.key==="Backspace"){ event.preventDefault(); put(null); }
    // Typing starts the cell over, in the field above.
    else if([...event.key].length===1){ event.preventDefault(); value.value=event.key; typing=true; value.focus(); }
  });
  function draw() {
    const list=ctx.view().children.get("")??[];
    if(!ctx.node(id)) id=list[0];
    arrange(tabs,list.map(sheet=>{
      const name=ctx.node(sheet).attrs.name??"", found=[...tabs.children].find(tab=>tab.dataset.id===sheet), tab=found??action("",()=>{ commit(); id=sheet; row=col=top=left=0; draw(); look(); });
      reword(tab,name); tab.dataset.id=sheet;
      tab.setAttribute("role","tab"); tab.setAttribute("aria-selected",String(sheet===id));
      return tab;
    }));
    grid.dir=cells().dir??"ltr";
    for(const [i,head] of heads.entries()) reword(head,letters(left+i));
    for(const [j,{head,fields}] of lines.entries()) {
      const r=top+j;
      reword(head,String(r+1));
      for(const [i,cell] of fields.entries()) {
        const c=left+i;
        reword(cell,at(r,c));
        cell.dataset.cell=r+","+c;
        if(r===row && c===col) cell.setAttribute("aria-selected","true"); else cell.removeAttribute("aria-selected");
      }
    }
    // Not under the hands of somebody who writes where to go.
    if(document.activeElement!==where) where.value=cellName(row,col);
    if(!typing) value.value=at(row,col);
    if(!busy(name)) name.value=cells().name??"";
    value.readOnly=!ctx.edits();
    ctx.marks();
  }
  const page=(en,ar,dr,dc)=>action(tr(en,ar),()=>{ top=Math.max(0,top+dr); left=Math.max(0,left+dc); draw(); });
  const more=action(tr("Add sheet","إضافة ورقة"),()=>{
    let made;
    ctx.write(model=>{ const out=model.create("sheet",{attrs:{name:tr("Sheet","ورقة")+(ctx.view().children.get("").length+1)}}); made=out.id; return out.ops; });
    if(made){ id=made; go(0,0); }
  });
  const drop=action(tr("Delete sheet","حذف الورقة"),()=>{ if(ctx.view().children.get("").length>1) ctx.write(model=>model.remove(id)); });
  tools.append(where,value,page("Up","أعلى",-ROWS,0),page("Down","أسفل",ROWS,0),page("Back","السابق",0,-COLS),page("Next","التالي",0,COLS),
    name,more,drop);
  name.addEventListener("change",()=>{ if(name.value.trim()) ctx.write(model=>model.set(id,{name:name.value.trim()})); draw(); });
  draw();
  return {root,editing:[name,more,drop],patch:draw,all:draw,own:[where,value],enter:commit,
    // The first character starts a cell over without an event, and no browser reports it as a change.
    typed:()=>typing && value.value!==at(row,col)?value:null,
    show({target,start}){ if(ctx.node(target)){ commit(); id=target; go(...cellPlace(start)); grid.focus(); } },
    boxes:(target,start)=>target===id?[grid.querySelector('[data-cell="'+cellPlace(start).join(",")+'"]')].filter(Boolean):[]};
}

// ---- Slides, diagrams and PDF pages ----
const near=n=>String(Math.round(n*100)/100);
const SVG="http://www.w3.org/2000/svg";
function stage(ctx,busy) {
  const {app}=ctx.view(), root=el("div",null,"live-doc"), pages=el("div",null,"live-tabs"), tools=el("div",null,"live-tools"), page=el("div",null,"live-stage"), side=el("div",null,"live-side");
  pages.setAttribute("role","tablist");
  tools.setAttribute("role","toolbar");
  page.tabIndex=-1;
  root.append(pages,tools,page,side);
  if(app==="wathaeq") page.before(el("p",tr("Notes and highlights are shared, with their place on each page. The pages themselves stay in your PDF.",
    "تتم مشاركة الملاحظات والتمييز مع مواضعها في كل صفحة. أما الصفحات نفسها فتبقى في ملف PDF لديك."),"live-hint"));
  let id=ctx.view().children.get("")[0], chosen=null, joining=false, spot=[40,40], field=null, dragging=null;
  let connect;
  const things=new Map();
  const area=()=>{ const [w,h]=numbers(ctx.node(id)?.attrs.size??"960,540"); return [w||960,h||540]; };
  const kids=()=>(ctx.view().children.get(id)??[]).map(id=>ctx.node(id));
  const title={slide:["Slide","شريحة"],page:["Page","صفحة"],shape:["Shape","شكل"],node:["Node","عقدة"],connector:["Connector","رابط"],
    note:["Note","ملاحظة"],comment:["Comment","تعليق"],highlight:["Highlight","تمييز"]};
  const said=node=>tr(...title[node.kind])+(node.text?" · "+node.text.slice(0,60):"");
  const areas=node=>(node.attrs.areas??"").split(";").filter(Boolean).map(numbers);
  /** What a thing covers: left, top, width and height. */
  const place=node=>{
    if(node.kind==="highlight") {
      const all=areas(node), left=Math.min(...all.map(a=>a[0])), top=Math.min(...all.map(a=>a[1]));
      return all.length?[left,top,Math.max(...all.map(a=>a[0]+a[2]))-left,Math.max(...all.map(a=>a[1]+a[3]))-top]:[0,0,0,0];
    }
    const [x,y]=numbers(node.attrs.at??"20,20"), [w,h]=node.attrs.size?numbers(node.attrs.size):node.kind==="shape" || node.kind==="node"?[120,50]:[18,18];
    return [x,y,w,h];
  };
  const values=(node,key)=>node.attrs[key]!==undefined?numbers(node.attrs[key]):key==="at"?place(node).slice(0,2):key==="size"?place(node).slice(2):[0];
  /** Move something by so much. A highlight goes with all its lines. */
  const move=(id,dx,dy)=>{
    const node=ctx.node(id);
    if(node?.attrs.areas) ctx.write(model=>model.set(id,{areas:areas(node).map(([x,y,w,h])=>[x+dx,y+dy,w,h].map(near).join(",")).join(";")}));
    else if(node){ const [x,y]=place(node); ctx.write(model=>model.set(id,{at:near(x+dx)+","+near(y+dy)})); }
  };
  function choose(next,focus) {
    const from=chosen && ctx.node(chosen);
    if(joining && next && from?.kind==="node" && ctx.node(next)?.kind==="node" && next!==chosen) {
      ctx.write(model=>model.create("connector",{parent:id,attrs:{from:chosen,to:next,route:"straight"}}).ops);
      joining=false;
    }
    chosen=next;
    draw();
    if(chosen) ctx.look({target:chosen,start:0,end:0});
    if(focus) field?.area.focus();
  }
  function thing(node) {
    const box=el("div",null,"live-thing live-"+node.kind);
    box.tabIndex=0;
    box.setAttribute("role","button");
    box.addEventListener("focus",()=>{ if(chosen!==node.id && !dragging) choose(node.id); });
    box.addEventListener("dblclick",()=>field?.area.focus());
    box.addEventListener("keydown",event=>{
      const by=event.shiftKey?10:1, step={ArrowUp:[0,-by],ArrowDown:[0,by],ArrowLeft:[-by,0],ArrowRight:[by,0]}[event.key];
      if(event.key==="Enter"){ event.preventDefault(); field?.area.focus(); }
      else if(event.key==="Delete" && ctx.edits()){ event.preventDefault(); ctx.write(model=>model.remove(node.id)); }
      else if(step && ctx.edits()){ event.preventDefault(); move(node.id,...step); }
    });
    box.addEventListener("pointerdown",event=>{
      choose(node.id);
      if(!ctx.edits() || event.button) return;
      const scale=area()[0]/page.clientWidth, from=[event.clientX,event.clientY];
      dragging={by:null};
      box.setPointerCapture(event.pointerId);
      box.onpointermove=e=>{
        const by=[e.clientX-from[0],e.clientY-from[1]];
        if(!dragging.by && Math.hypot(...by)<3) return;
        dragging.by=by;
        box.style.translate=by.map(n=>n+"px").join(" ");
      };
      box.onpointerup=box.onpointercancel=e=>{
        box.onpointermove=box.onpointerup=box.onpointercancel=null;
        box.style.translate="";
        const {by}=dragging;
        dragging=null;
        if(by && e.type==="pointerup") move(node.id,...by.map(n=>n*scale));
        // What others did meanwhile.
        draw();
      };
    });
    return box;
  }
  const svg=(tag,attrs={})=>{ const node=document.createElementNS(SVG,tag); for(const key in attrs) node.setAttribute(key,attrs[key]); return node; };
  const lines=svg("svg");
  function wire({id}) {
    const line=svg("g",{tabindex:"0",role:"button"});
    line.append(svg("path",{class:"live-reach"}),svg("path"),svg("text",{"text-anchor":"middle"}));
    line.addEventListener("click",()=>choose(id));
    line.addEventListener("focus",()=>{ if(chosen!==id) choose(id); });
    line.addEventListener("keydown",event=>{
      if(event.key==="Enter"){ event.preventDefault(); field?.area.focus(); }
      else if(event.key==="Delete" && ctx.edits()){ event.preventDefault(); ctx.write(model=>model.remove(id)); }
    });
    return line;
  }
  /** Where a line begins: the middle of a thing, or a place on the page. */
  const end=value=>{ const node=ctx.node(value?.split(":")[0]); if(node){ const [x,y,w,h]=place(node); return [x+w/2,y+h/2]; } return /^-?[\d.]+,-?[\d.]+$/.test(value)?numbers(value):null; };
  page.addEventListener("click",event=>{
    if(event.target!==page && event.target!==lines) return;
    const box=page.getBoundingClientRect(), scale=area()[0]/box.width;
    spot=[(event.clientX-box.left)*scale,(event.clientY-box.top)*scale];
    choose(null);
  });
  function properties() {
    const node=chosen && ctx.node(chosen);
    if(!node){ field=null; side.replaceChildren(); return; }
    if(side.dataset.id!==chosen || !field) {
      side.dataset.id=chosen;
      field=words(ctx,chosen,tr("Text of the selected object","نص العنصر المحدد"));
      const set=(name,key,part=0)=>{
        const {box,field}=named(tr(...name),"number");
        Object.assign(field,{step:"any",part,name:key});
        field.addEventListener("change",()=>{
          const node=ctx.node(chosen), parts=node && values(node,key);
          if(!node || !Number.isFinite(field.valueAsNumber)) return properties();
          parts[part]=key==="size" || part>1?Math.max(1,field.valueAsNumber):field.valueAsNumber;
          ctx.write(model=>model.set(chosen,{[key]:parts.map(near).join(",")}));
        });
        return box;
      };
      const one=node.kind==="highlight" && areas(node).length===1;
      const paint=(name,key)=>{ const {box,field}=named(tr(...name),"color"); field.name=key; field.addEventListener("change",()=>ctx.write(model=>model.set(chosen,{[key]:field.value}))); return box; };
      const parts=[];
      if(["shape","node","note","comment"].includes(node.kind)) parts.push(set(["Left","يسار"],"at"),set(["Top","أعلى"],"at",1));
      if(["shape","node"].includes(node.kind)) parts.push(set(["Width","العرض"],"size"),set(["Height","الارتفاع"],"size",1),set(["Angle","الزاوية"],"angle"),paint(["Fill","التعبئة"],"fill"));
      if(one) parts.push(...[["Left","يسار"],["Top","أعلى"],["Width","العرض"],["Height","الارتفاع"]].map((name,i)=>set(name,"areas",i)));
      if(["note","highlight"].includes(node.kind)) parts.push(paint(["Color","اللون"],"color"));
      side.replaceChildren(el("strong",tr(...title[node.kind])),field.root,...parts,action(tr("Delete","حذف"),()=>ctx.write(model=>model.remove(chosen))));
    }
    field.update();
    for(const box of side.querySelectorAll("input")) {
      box.disabled=!ctx.edits();
      if(!busy(box)) box.value=box.type==="color"?node.attrs[box.name]??"#ffffff":near(values(node,box.name)[box.part]);
    }
    side.querySelector("button").disabled=!ctx.edits();
  }
  function draw() {
    const list=ctx.view().children.get("")??[];
    if(!ctx.node(id)) id=list[0];
    if(chosen && ctx.node(chosen)?.parent!==id) chosen=null;
    arrange(pages,list.map((item,i)=>{
      const found=[...pages.children].find(tab=>tab.dataset.id===item), tab=found??action("",()=>{ id=item; chosen=null; draw(); ctx.look({target:id,start:0,end:0}); });
      const {attrs,kind}=ctx.node(item);
      reword(tab,kind==="page" && attrs.name && !/^\d+$/.test(attrs.name)?attrs.name:String(i+1));
      tab.title=tr(...title[kind])+" "+(i+1);
      tab.dataset.id=item;
      tab.setAttribute("role","tab"); tab.setAttribute("aria-selected",String(item===id));
      return tab;
    }));
    const [w,h]=area(), all=kids(), boxes=all.filter(node=>node.kind!=="connector");
    page.style.aspectRatio=w+" / "+h;
    lines.setAttribute("viewBox","0 0 "+w+" "+h);
    arrange(lines,all.filter(node=>node.kind==="connector").flatMap(node=>{
      const from=end(node.attrs.from), to=end(node.attrs.to);
      if(!from || !to) return [];
      if(!things.has(node.id)) things.set(node.id,wire(node));
      const line=things.get(node.id), [reach,path,label]=line.children, middle=(from[0]+to[0])/2;
      for(const part of [reach,path]) part.setAttribute("d",node.attrs.route==="orthogonal"?`M${from}H${middle}V${to[1]}H${to[0]}`:`M${from}L${to}`);
      path.style.stroke=node.attrs.stroke??"";
      label.setAttribute("x",middle); label.setAttribute("y",(from[1]+to[1])/2-4);
      label.textContent=node.text;
      line.dataset.id=node.id;
      line.setAttribute("aria-label",said(node));
      line.setAttribute("aria-pressed",String(node.id===chosen));
      return [line];
    }));
    for(const key of [...things.keys()]) if(!all.some(node=>node.id===key)) things.delete(key);
    arrange(page,[lines,...boxes.map(node=>{
      if(!things.has(node.id)) things.set(node.id,thing(node));
      const box=things.get(node.id), [x,y,width,height]=place(node), note=node.kind==="note" || node.kind==="comment", lit=node.kind==="highlight";
      Object.assign(box.style,{left:x/w*100+"%",top:y/h*100+"%",width:note?"":width/w*100+"%",height:note?"":height/h*100+"%",
        rotate:node.attrs.angle?node.attrs.angle+"deg":"",background:lit?"":node.attrs.fill??node.attrs.color??"",borderColor:node.attrs.stroke??""});
      box.classList.toggle("live-round",/ellipse|rounded|roundRect/.test(node.attrs.shape??""));
      box.dir=node.attrs.dir??"auto";
      if(lit) box.replaceChildren(...areas(node).map(([ax,ay,aw,ah])=>{
        const line=el("span");
        Object.assign(line.style,{left:(ax-x)/width*100+"%",top:(ay-y)/height*100+"%",width:aw/width*100+"%",height:ah/height*100+"%",background:node.attrs.color??"#fff176"});
        return line;
      }));
      else if(box.textContent!==(note?"":node.text)) box.textContent=note?"":node.text;
      box.title=note || lit?node.text:"";
      box.dataset.id=node.id;
      box.setAttribute("aria-label",said(node));
      box.setAttribute("aria-pressed",String(node.id===chosen));
      return box;
    })]);
    connect?.setAttribute("aria-pressed",String(joining));
    properties();
    ctx.marks();
  }
  const add=(kind,attrs)=>()=>{
    let made;
    ctx.write(model=>{ const out=model.create(kind,{parent:id,attrs:attrs(spot.map(near).join(","))}); made=out.id; return out.ops; });
    if(made){ spot=spot.map(n=>n+12); choose(made,true); }
  };
  const top=kind=>()=>{
    let made;
    const {size}=ctx.node(id)?.attrs??{};
    ctx.write(model=>{ const out=model.create(kind,{after:id,attrs:size?{size}:{}}); made=out.id; return out.ops; });
    if(made){ id=made; chosen=null; draw(); }
  };
  tools.append(...{
    shara2e7:()=>[action(tr("Add slide","إضافة شريحة"),top("slide")),action(tr("Add text","إضافة نص"),add("shape",at=>({at,size:"240,60",shape:"rect"}))),
      action(tr("Delete slide","حذف الشريحة"),()=>{ if((ctx.view().children.get("")??[]).length>1) ctx.write(model=>model.remove(id)); })],
    rosoom:()=>[action(tr("Add page","إضافة صفحة"),top("page")),action(tr("Add node","إضافة عقدة"),add("node",at=>({at,size:"120,50",shape:"rect"}))),
      connect=action(tr("Connect to…","ربط بـ…"),()=>{ joining=ctx.node(chosen)?.kind==="node" && !joining; draw(); },false)],
    wathaeq:()=>[action(tr("Add note","إضافة ملاحظة"),add("note",at=>({at,color:"#ffe08a"}))),action(tr("Add highlight","إضافة تمييز"),add("highlight",at=>({areas:at+",160,16",color:"#fff176"}))),
      action(tr("Add review comment","إضافة تعليق مراجعة"),add("comment",at=>({at})))],
  }[app]());
  draw();
  return {root,editing:[tools],patch(){ if(!dragging) draw(); },all:draw,
    show({target,start,end}) {
      const node=ctx.node(target);
      if(!node) return;
      if(node.parent){ id=node.parent; choose(target); field?.select(start,end); } else { id=target; chosen=null; draw(); }
    },
    boxes:target=>[things.get(target)??(target===id && page)].filter(Boolean)};
}

/** The view of an application. */
export function view(ctx) {
  // A field of one line counts when it is left, and a word that is composed when it is complete.
  // The fields in `own` are looked after by their view. `before` is what such a field began with.
  let draft=null, before="";
  const busy=field=>document.activeElement===field || draft===field;
  const {editing,all,own=[],typed,enter,...out}=({nosos:text,jadawel:sheet}[ctx.view().app]??stage)(ctx,busy), {root}=out;
  const single=field=>field.localName==="input" && !own.includes(field);
  root.addEventListener("compositionstart",({target})=>{ draft=target; });
  root.addEventListener("compositionend",({target})=>{ if(!single(target)) draft=null; });
  root.addEventListener("input",({target})=>{ if(single(target)) draft=target; });
  // Before the field itself hears of it, which may draw it again.
  root.addEventListener("change",event=>{
    const {target}=event;
    // Some browsers report a change when the page is paused. Nobody has left the field, and nothing
    // can be written now. Nor can it once the document has ended, and what is said about that stays.
    if(target.localName==="input" && (ctx.frozen || target.closest("[inert]"))) {
      event.stopPropagation();
      if(single(target)) draft=target;
      return;
    }
    draft=null;
    before=target.value;
  },true);
  /** A browser that took the focus away in between may not report a change any more. */
  const settle=()=>{
    const field=draft;
    if(field?.isConnected && single(field) && field.value!==before && ctx.edits()) field.dispatchEvent(new Event("change",{bubbles:true}));
    draft=null;
  };
  root.addEventListener("focusin",({target})=>{ if(draft===target) return; settle(); before=target.value; });
  // While the page is paused the focus goes, and nobody has left the field.
  root.addEventListener("focusout",({target})=>{ if(!(draft===target && single(target) && target.closest("[inert]"))) settle(); });
  return {...out,freeze:()=>freeze(root),
    /** The field where something was typed that is not in the document yet, or null. */
    pending:()=>draft?.isConnected?draft:typed?.()??null,
    /** Takes that into the document, as if the field had been left. */
    enter(){ draft?.blur(); settle(); enter?.(); },
    /** What this person may do has changed. */
    role(){ for(const part of editing) part.hidden=!ctx.edits(); all(); }};
}
