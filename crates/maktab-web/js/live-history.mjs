// The versions of a shared document: what there was, how it differs from now, and bringing it
// back. To bring one back is a change like any other, so the one before it is still there.
import { cellPlace } from "./live-document.mjs";
import { cellName, el, tr } from "./live-view.mjs";
import { ICONS, field, press, toast, when, windowOf } from "./live-tools.mjs";

const LINES=400;
/** What stands in a document, line by line. `key` finds the same place in another version. */
export function lines(outline) {
  const out=[];
  for(const {id,kind,text,attrs} of outline?.list()??[]) {
    if(kind==="sheet") {
      out.push({key:id,text:attrs.name??""});
      const cells=Object.keys(attrs).filter(key=>key.startsWith("c:")).map(key=>key.split(":").slice(1).map(Number)).sort((a,b)=>a[0]-b[0] || a[1]-b[1]);
      for(const [row,col] of cells) out.push({key:id+row+":"+col,text:cellName(row,col)+"  "+attrs["c:"+row+":"+col]});
    } else if(text) out.push({key:id,text});
  }
  return out;
}
/** Each line of a version, and whether it says something else now or is not there. */
export function compare(then,now) {
  const today=new Map(now.map(line=>[line.key,line.text]));
  return then.map(line=>({...line,changed:today.get(line.key)!==line.text}));
}
const label=version=>version.kind==="original"?tr("Original","النسخة الأولى"):version.label?version.label:
  version.kind==="restore"?tr("Restored","مستعادة"):tr("Auto-save","حفظ تلقائي");

export function openHistory({panel,ctx,run,edits}) {
  const {session}=ctx, view=windowOf(panel,"drawer",tr("Version history","سجل الإصدارات")), {body}=view;
  const name=field(tr("Name this version","اسم هذا الإصدار")), list=el("div",null,"version-list"), preview=el("div",null,"preview-box");
  const note=el("p",null,"drawer-sub"), older=press("btn-outline",tr("Older versions","إصدارات أقدم"),run(()=>load(next)));
  note.setAttribute("role","status");
  name.maxLength=120;
  let next=null, turn=0;
  // What was saved for a document that was closed meanwhile is there when it is opened again.
  const stays=()=>session===ctx.session && !session.over;
  preview.hidden=older.hidden=true;
  const save=run(async()=>{
    if(!name.value.trim()) return name.focus();
    await session.nameVersion(name.value.trim());
    if(!stays()) return;
    name.value="";
    toast(panel,tr("Version saved","حُفظ الإصدار"));
    await load();
  });
  name.addEventListener("keydown",event=>{ if(event.key==="Enter" && !event.isComposing) save(); });
  const naming=el("div",null,"invite-row");
  naming.append(name,press("btn-outline",tr("Save","حفظ"),save));
  if(edits()) body.append(naming);
  body.append(note,list,older,preview);

  async function load(before) {
    const page=await session.versions(before);
    if(!view.open) return;
    if(before===undefined) list.replaceChildren();
    for(const version of page.versions) {
      const row=press("version-row",null,run(()=>show(version,row))), time=el("span",version.at?when(version.at):"","version-time"), words=el("bdi",label(version));
      row.setAttribute("aria-pressed","false");
      row.append(words,time);
      list.append(row);
    }
    next=page.before;
    older.hidden=next===null;
    note.textContent=page.head?"":tr("Changes will appear here.","ستظهر التغييرات هنا.");
    note.hidden=!note.textContent;
  }
  async function show(version,row) {
    const mine=++turn, {outline,head}=await session.version(version.rev);
    // What others wrote can be in the room and still on its way here. Not waited for without an end:
    // what is compared is what is here, and only on top of that can the version be brought back.
    for(let i=0;i<40 && mine===turn && view.open && session.synced && session.rev<head;i++) await new Promise(go=>setTimeout(go,50));
    if(mine!==turn || !view.open) return;
    const seen=session.rev, today=lines(ctx.view());
    for(const other of list.children) { const on=other===row; other.classList.toggle("active",on); other.setAttribute("aria-pressed",String(on)); }
    const past=lines(outline), marked=compare(past,today);
    const alone=press("preview-tab",tr("Read-only preview","معاينة للقراءة فقط"),()=>draw(false)), beside=press("preview-tab",tr("Side by side","جنبًا إلى جنب"),()=>draw(true));
    const tabs=el("div",null,"preview-tabs"), box=el("div",null,"preview-page"), acts=el("div",null,"preview-acts");
    tabs.append(alone,beside);
    const block=(name,rows)=>{
      const code=el("div",null,"code-block");
      code.setAttribute("role","group");
      code.setAttribute("aria-label",name);
      code.tabIndex=0;
      for(const [i,{text,changed}] of rows.slice(0,LINES).entries()) {
        const line=el("div",null,"code-line"+(changed?" code-added":"")), number=el("span",String(i+1),"code-ln"), words=el(changed?"mark":"span",text);
        number.setAttribute("aria-hidden","true");
        words.dir="auto";
        line.append(number,words);
        code.append(line);
      }
      if(rows.length>LINES) code.append(el("div",tr((rows.length-LINES)+" more lines",(rows.length-LINES)+" سطرًا آخر"),"drawer-sub"));
      if(!rows.length) code.append(el("div",tr("Empty","فارغ"),"drawer-sub"));
      return code;
    };
    function draw(both) {
      alone.setAttribute("aria-pressed",String(!both));
      beside.setAttribute("aria-pressed",String(both));
      box.classList.toggle("beside",both);
      box.replaceChildren(block(label(version),marked),...both?[block(tr("Now","الآن"),compare(today,past))]:[]);
    }
    draw(false);
    if(edits()) acts.append(press("btn-restore",tr("Restore","استعادة"),run(async()=>{
      try { await session.restoreVersion(version.rev,seen); }
      catch(error) {
        if(error.reason==="unchanged") throw Error("same");
        if(error.reason!=="changed") throw error;
        // Somebody wrote since this was put beside the document. It is shown again, with that.
        await show(version,row);
        throw Error("newer");
      }
      console.debug("live.version.restored");
      if(!stays()) return;
      view.close();
      toast(panel,tr("Version restored","استُعيد الإصدار"));
    })));
    preview.replaceChildren(tabs,box,acts);
    preview.hidden=false;
    preview.scrollIntoView({block:"nearest"});
  }
  run(()=>load())();
  return view;
}
