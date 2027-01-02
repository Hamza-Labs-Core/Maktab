// Two people wrote one cell at the same time, and one formula won. The cell says so to those who
// may decide it, and the card beside it has both.
import { cellNumber } from "./live-document.mjs";
import { edits as writes } from "./live-session.mjs";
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
  // Formulas that were put back here. Whether such a change may be undone is for the room to say, by
  // its number: only there is it known what the cell has by then, and nothing comes in between. What
  // this person wrote in the cell since may not have got there yet, so that is noted here.
  const watched=new Set(), sleep=ms=>new Promise(go=>setTimeout(go,ms));
  /** What was just written here. If it may have to go on top of an undoing, it says so itself: then the
      journal keeps it until that is known. */
  function edited(ops) {
    if(watched.size) for(const op of ops) {
      const all=JSON.parse(new TextDecoder().decode(op.intent));
      for(const {kind,id,key:cell,value} of all.intents??[all]) for(const mine of watched)
        if(!mine.done && mine.session===ctx.session && kind==="set_attr" && id===mine.item.target && cell===mine.item.cell) {
          mine.typed={value};
          if(!mine.asked) continue;
          (op.over??=[]).push({id:mine.id,undo:mine.op,...mine.item,value});
          if(!mine.wanted) void sure(mine);
        }
    }
  }
  /** What was written over an undoing and is not settled, from before the page was loaded again. */
  function adopt() {
    const {session}=ctx;
    for(const {id,undo,target,cell,value,settled} of session.claims.values()) if(!settled && ![...watched].some(mine=>mine.id===id && mine.session===session)) {
      const mine={session,item:{target,cell},op:undo,id,typed:{value},wanted:false,asked:true,done:false,note:undefined};
      watched.add(mine);
      void sure(mine);
    }
  }
  /** False if nobody waits for it any more: the document is closed, or this person may not edit it.
      Somebody who waits for a place among those who edit still may. */
  const on=mine=>watched.has(mine) && stays(mine.session) && !(mine.session.role && !writes(mine.session.role) && !mine.session.waiting);
  function drop(mine) {
    watched.delete(mine);
    mine.note?.remove();
  }
  /** Whether this page has all that the room had by then, with what this person wrote. Before that what
      is newer than the undoing may not be here yet, and nothing goes on top of it. */
  const whole=({session},rev)=>session.synced && session.model && may() && !ctx.locked() && session.rev>=rev && !session.unsaved && session.outbox.every(({op,fresh})=>!op || fresh);
  /** If the cell has what the undoing put there, what this person wrote goes on top of it, also if they
      emptied the cell. That wrote without knowing of the other one, and lost to it only by the clock.
      What anybody else wrote there stays. */
  function onTop({session,typed,item},by) {
    const {target,cell}=item, {model}=session;
    if(!typed || !by || !model.get(target)) return;
    const [now]=model.wrote([item]);
    if(now && now.peer===Number(by.peer) && (by.counter===undefined || now.counter===by.counter)) return ctx.write(model=>model.set(target,{[cell]:typed.value}));
  }
  /** The answer got lost, and this person has written in the cell since. Nobody else says whether it was
      undone, if that comes in one piece with other changes. So the room is asked under the same number,
      and only once it has what was written: then it gives the old answer, or refuses, and undoes nothing. */
  async function sure(mine) {
    if(mine.sure) return;
    mine.sure=true;
    const {session}=mine;
    for(let wait=250;on(mine) && !mine.done;await sleep(wait)) {
      if(mine.wanted || session.status!=="saved" || !may() || ctx.locked()) continue;
      let answer;
      try { answer=await session.undoSettled(mine.item,mine.op,mine.id); }
      catch(error) {
        if(error.reason==="changed" || ["400","404"].includes(error.message)) {
          // It was never undone, and never will be under this number.
          void session.settleClaim(mine.id);
          break;
        }
        wait=Math.min(wait*2,30000);
        continue;
      }
      await finish(mine,answer);
      break;
    }
    if(!mine.wanted) drop(mine);
  }
  /** Wait until the undoing is here, and settle what this person wrote over it. It may come by itself,
      which `arrived` hears of, or in a newer copy of the whole document, and nobody says then what is
      in it. Somebody who waits for a place to edit sees it and can write nothing: then it is over
      only if there is nothing to go on top. */
  async function finish(mine,{rev=0,by}) {
    const {session}=mine, seen=()=>!mine.typed && session.waiting && session.synced && session.rev>=rev;
    while(on(mine) && !mine.done && !whole(mine,rev) && !seen()) await sleep(50);
    if(on(mine) && !mine.done) {
      mine.done=true;
      // What could not be written stays in the journal, for the next time that the document is opened.
      if(onTop(mine,by)!==false) void session.settleClaim(mine.id);
    }
    // It was done although the answer got lost.
    if(!mine.wanted) drop(mine);
  }
  /** A change of the room is here. If it undoes a formula, and something was written in the cell before
      that was seen, the newer words of this person go on top of it. Whether the cell has it from there
      is only seen now: what the room writes later may have the same writer. */
  function arrived({id,peer}) {
    for(const mine of watched) if(mine.id===id && mine.session===ctx.session && !mine.done) {
      const {model}=mine.session, [now]=model.get(mine.item.target)?model.wrote([mine.item]):[];
      void finish(mine,{by:now?.peer===Number(peer)?now:null});
    }
  }
  function offer(mine,words) {
    const note=mine.note=undoing=toast(panel,words,()=>{ if(!mine.wanted) void back(mine,note); return false; });
  }
  async function back(mine,note) {
    const {session,item}=mine, end=words=>{
      void session.settleClaim(mine.id);
      drop(mine);
      note.remove();
      if(words) toast(panel,words);
    };
    // Nothing is undone while somebody ends the sharing. If that fails, it is still offered.
    if(!on(mine) || !may() || ctx.locked()) return;
    const changed=tr("This cell was changed meanwhile. Nothing was undone.","تغيّرت هذه الخلية في هذه الأثناء. لم يُتراجع عن شيء.");
    if(mine.typed) {
      if(!mine.asked) return end(changed);
      // Nobody knows whether it was undone when it was asked first. If so, what was written goes on top.
      note.remove();
      return void toast(panel,tr("This cell was changed meanwhile.","تغيّرت هذه الخلية في هذه الأثناء."));
    }
    mine.wanted=mine.asked=true;
    reword(note.firstChild,tr("Undoing as soon as the change is here…","سيتم التراجع فور وصول التغيير…"));
    note.querySelector("button").setAttribute("aria-disabled","true");
    let answer;
    // Asked again under the same number, it is done once.
    try { answer=await session.undoSettled(item,mine.op,mine.id); }
    catch(error) {
      if(!on(mine)) return;
      mine.wanted=false;
      if(mine.done) return end();
      if(error.reason==="changed") return end(changed);
      if(["400","404"].includes(error.message)) return end(tr("This cannot be undone here. Nothing was changed.","لا يمكن التراجع عن هذا هنا. لم يتغيّر شيء."));
      note.remove();
      if(mine.typed) void sure(mine);
      return offer(mine,tr("That did not work. Try again.","تعذّر إكمال الطلب. أعد المحاولة."));
    }
    await finish(mine,answer);
    drop(mine);
  }
  const other=press("btn-other","",run(async()=>{
    const {session}=ctx, item=here(), {target,cell}=item;
    const mine={session,item:{target,cell},op:undefined,id:crypto.randomUUID(),typed:undefined,wanted:false,asked:false,done:false,note:undefined};
    watched.add(mine);
    let undo;
    try { ({undo}=await decide(item,true)); }
    catch(error){ watched.delete(mine); throw error; }
    console.debug("live.cell.restored");
    if(!stays(session)) return;
    const words=tr("Other formula restored","استُعيدت الصيغة الأخرى");
    // A server that gives no number for it cannot undo it safely. Nobody guesses here instead.
    if(!undo){ watched.delete(mine); return void toast(panel,words); }
    mine.op=undo;
    offer(mine,words);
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
  return {draw,refresh,arrived,edited,adopt,
    /** Whether something is still to be undone, or it is not known yet whether what was written since is
        still there after it. */
    waiting:()=>[...watched].some(({wanted,asked,done,typed})=>wanted || asked && !done && !!typed),
    /** After others wrote: at most once in a while, however much they write. */
    soon(){ if(may()) timer??=setTimeout(()=>{ timer=undefined; refresh(); },800); },
    clear(){ clearTimeout(timer); timer=undefined; turn++; list=[]; later.clear(); card.remove(); undoing?.remove(); undoing=undefined; watched.clear(); }};
}
