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
    let made;
    try { made=await session.settle({...item,kept:value(item)},restore); }
    catch(error) {
      if(!stays(session)) throw error;
      if(error.reason==="settled"){ gone(item); throw Error("settled"); }
      if(error.reason==="changed") refresh();
      throw error;
    }
    if(stays(session)) gone(item);
    return made;
  }
  // Formulas that were put back. The answer can be here before the formula, and by the time that it
  // is, somebody may have written there again. So `op` is the very write that stood in the cell when
  // the document was at the revision of the answer, and only that one is undone.
  const watched=new Set(), sleep=ms=>new Promise(go=>setTimeout(go,ms));
  /** Which write a cell has what it has from. */
  const source=({session,item})=>{ try { return JSON.stringify(session.model.wrote([item])[0]); } catch { return undefined; } };
  function arrived(rev) {
    for(const mine of watched) if(mine.session===ctx.session && mine.op===undefined && (mine.rev===undefined || mine.rev===rev)) mine.seen.set(rev,source(mine));
  }
  function back(mine) {
    const {session,item,before}=mine, {target,cell}=item;
    if(!stays(session) || !may()) return;
    mine.op??=mine.seen.get(mine.rev);
    if(!mine.op || value(item)!==item.lost || source(mine)!==mine.op) {
      toast(panel,tr("Somebody changed this cell meanwhile. Nothing was undone.","غيّر شخص آخر هذه الخلية في هذه الأثناء. لم يُتراجع عن شيء."));
      return;
    }
    return ctx.write(model=>model.set(target,{[cell]:before}));
  }
  /** The formula is still on its way. It is undone when it is here, with all that the room has by then:
      nobody's newer words are to be written over unseen. */
  async function whenHere(mine,note) {
    const {session}=mine, on=()=>watched.has(mine) && stays(session) && may();
    mine.wanted=true;
    reword(note.firstChild,tr("Undoing as soon as the change is here…","سيتم التراجع فور وصول التغيير…"));
    note.querySelector("button").setAttribute("aria-disabled","true");
    for(let head=null;on();) {
      // Nothing is written while somebody ends the sharing. If that fails, this goes on.
      if(ctx.locked()) await sleep(50);
      else if(session.synced && session.rev>=(head??mine.rev)) {
        if(head!==null) break;
        head=await session.versions().then(page=>page.head,()=>null);
        if(head!==null) continue;
        await sleep(1000);
      } else await sleep(50);
    }
    note.remove();
    if(on()) back(mine);
    watched.delete(mine);
  }
  const other=press("btn-other","",run(async()=>{
    const {session}=ctx, item=here(), before=value(item), {target,cell}=item;
    const mine={session,item:{target,cell,lost:item.lost},before,seen:new Map(),rev:undefined,op:undefined,wanted:false};
    watched.add(mine);
    try { ({rev:mine.rev}=await decide(item,true)); }
    catch(error){ watched.delete(mine); throw error; }
    console.debug("live.cell.restored");
    if(!stays(session)) return;
    const note=undoing=toast(panel,tr("Other formula restored","استُعيدت الصيغة الأخرى"),()=>{
      if(mine.wanted) return false;
      if(session.rev<mine.rev){ void whenHere(mine,note); return false; }
      const done=back(mine);
      if(done!==false) watched.delete(mine);
      return done;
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
  return {draw,refresh,arrived,
    /** Whether something is still to be undone. */
    waiting:()=>[...watched].some(({wanted})=>wanted),
    /** After others wrote: at most once in a while, however much they write. */
    soon(){ if(may()) timer??=setTimeout(()=>{ timer=undefined; refresh(); },800); },
    clear(){ clearTimeout(timer); timer=undefined; turn++; list=[]; later.clear(); card.remove(); undoing?.remove(); undoing=undefined; watched.clear(); }};
}
