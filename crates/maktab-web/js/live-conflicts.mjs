// Two people wrote one cell at the same time, and one formula won. The cell says so to those who
// may decide it, and the card beside it has both.
import { cellNumber } from "./live-document.mjs";
import { cellName, el, reword, tr } from "./live-view.mjs";
import { press, toast } from "./live-tools.mjs";

const spot=cell=>cell.split(":").slice(1).map(Number);
const key=({target,cell,lost})=>JSON.stringify([target,cell,lost]);
export function conflicts({panel,ctx,run}) {
  let list=[], marked=[], timer, turn=0, undoing;
  const later=new Set();
  const card=el("section",null,"juice conflict-card"), title=el("strong",null,"conflict-title"), desc=el("p",null,"conflict-desc"), both=el("dl",null,"conflict-both");
  const acts=el("div",null,"conflict-actions"), kept=el("dd"), lost=el("dd");
  title.id="conflict-title";
  card.hidden=true;
  card.setAttribute("aria-labelledby",title.id);
  for(const value of [kept,lost]){ value.className="formula-pill"; value.dir="auto"; }
  both.append(el("dt",tr("Current","الحالية")),kept,el("dt",tr("Other","الأخرى")),lost);
  const may=()=>ctx.session?.app==="jadawel" && ctx.edits();
  const value=item=>ctx.node(item.target)?.attrs[item.cell]??null, now=item=>value(item)??"";
  const here=()=>{
    const at=ctx.session?.at;
    return may() && at && list.find(item=>item.target===at.target && cellNumber(...spot(item.cell))===at.start);
  };
  /** Whether this is still the document that is open. An answer that comes later is not about the
      one that is here now. What was decided is in the room, and is seen when it is opened again. */
  const stays=session=>session===ctx.session && !session.over;
  const gone=item=>{ list=list.filter(other=>key(other)!==key(item)); draw(); };
  /** `kept` is what this person sees there, and `written` in the item the change it came with.
      The room refuses if it is not that any more. */
  async function decide(item,restore) {
    const {session}=ctx;
    try { await session.settle({...item,kept:value(item)},restore); }
    catch(error) {
      if(!stays(session)) throw error;
      if(error.reason==="settled"){ gone(item); throw Error("settled"); }
      if(error.reason==="changed") refresh();
      throw error;
    }
    if(stays(session)) gone(item);
  }
  const other=press("btn-other","",run(async()=>{
    const {session}=ctx, item=here(), before=value(item), {target,cell}=item;
    await decide(item,true);
    console.debug("live.cell.restored");
    if(!stays(session)) return;
    undoing=toast(panel,tr("Other formula restored","استُعيدت الصيغة الأخرى"),()=>{
      // Only back to what this undoes. Somebody may have written there since.
      if(stays(session) && may() && value(item)===item.lost) return ctx.write(model=>model.set(target,{[cell]:before}));
    });
  }));
  const keep=press("btn-keep",tr("Keep current","إبقاء الحالية"),run(async()=>{
    // That somebody else has settled it already is what was asked for.
    await decide(here(),false).catch(error=>{ if(error.message!=="settled") throw error; });
    console.debug("live.cell.kept");
  }));
  // For this visit and this person only. Nobody has decided anything.
  const dismiss=press("btn-dismiss",tr("Dismiss","تجاهل"),()=>{ const item=here(); later.add(key(item)); gone(item); });
  acts.append(keep,other,dismiss);
  card.append(title,desc,both,acts);

  function draw() {
    for(const box of marked){ box.classList.remove("sheet-cell-conflict"); box.removeAttribute("aria-description"); }
    marked=[];
    const {shown}=ctx;
    if(!shown || !may()){ card.hidden=true; return; }
    for(const item of list) for(const box of shown.boxes(item.target,cellNumber(...spot(item.cell)))) {
      box.classList.add("sheet-cell-conflict");
      box.setAttribute("aria-description",tr("Two people edited this cell","حرّر شخصان هذه الخلية"));
      marked.push(box);
    }
    const item=here();
    if(card.parentNode!==shown.root) shown.root.append(card);
    card.hidden=!item;
    if(!item) return;
    const formula=[item.lost,now(item)].some(value=>value.startsWith("="));
    reword(title,tr("Cell "+cellName(...spot(item.cell))+" changed","تغيّرت الخلية "+cellName(...spot(item.cell))));
    reword(desc,formula?tr("Two people edited the same formula.","حرّر شخصان الصيغة نفسها."):tr("Two people edited the same value.","حرّر شخصان القيمة نفسها."));
    kept.textContent=now(item) || tr("Empty","فارغة");
    lost.textContent=item.lost || tr("Empty","فارغة");
    // Written again since: then it is not between these two any more, whatever it reads.
    other.hidden=item.replaced || value(item)!==item.kept;
    reword(other,formula?tr("Restore other formula","استعادة الصيغة الأخرى"):tr("Restore other value","استعادة القيمة الأخرى"));
  }
  async function refresh() {
    const mine=++turn, {session}=ctx;
    if(!may() || !session.synced){ list=[]; return draw(); }
    const found=await session.cellConflicts().catch(()=>null);
    if(!found || mine!==turn || session!==ctx.session) return;
    list=found.filter(item=>!later.has(key(item)));
    draw();
  }
  return {draw,refresh,
    /** After others wrote: at most once in a while, however much they write. */
    soon(){ if(may()) timer??=setTimeout(()=>{ timer=undefined; refresh(); },800); },
    clear(){ clearTimeout(timer); timer=undefined; turn++; list=[]; later.clear(); card.remove(); undoing?.remove(); undoing=undefined; }};
}
