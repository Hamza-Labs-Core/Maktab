// Two people wrote one cell at the same time, and one formula won. The cell says so to those who
// may decide it, and the card beside it has both.
import { cellNumber } from "./live-document.mjs";
import { edits as writes } from "./live-session.mjs";
import { cellName, el, reword, tr } from "./live-view.mjs";
import { press, toast } from "./live-tools.mjs";

const spot=cell=>cell.split(":").slice(1).map(Number);
/** How many changes of its own a value names that it may go on top of, next to the undoing. */
const OVER=15;
const key=({target,cell,lost})=>JSON.stringify([target,cell,lost]);
/** Why the room will not put a value on top of an undoing, however often it is asked. Nothing for a
    refusal that says only who is here or that it is a bad moment. */
const final=({message:code,reason})=>code==="409"?reason==="changed" && "changed":code==="413"?"size":
  /^4\d\d$/.test(code) && !["401","403","408","412","425","429"].includes(code) && "failed";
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
      journal keeps it until that is known. `over` has the numbers of the changes that it may go on top
      of: the undoing, and what was already put on top of that. `again` is its own number for that.
      Another tab may have asked for the one before under its number, so that counts from the start. */
  function edited(ops) {
    const {session}=ctx, newer=new Set();
    if(watched.size || session.refused.size) for(const op of ops) {
      const all=JSON.parse(new TextDecoder().decode(op.intent)), last=new Map();
      // To write once more what is there empties the cell first. What counts is the last of it.
      for(const {kind,id,key,value} of all.intents??[all]) if(kind==="set_attr") last.set(JSON.stringify([id,key]),{id,cell:key,value});
      for(const {id,cell,value} of last.values()) {
        for(const old of session.refused.values()) if(old.target===id && old.cell===cell) newer.add(old.again);
        for(const mine of watched) if(mine.session===ctx.session && !(mine.done && !mine.typed) && id===mine.item.target && cell===mine.item.cell) {
          mine.wrote=true;
          if(!mine.asked) continue;
          // To try the undoing again is not offered any more: this is newer.
          if(!mine.wanted) mine.note?.remove();
          if(mine.typed) noteTried(mine);
          mine.typed={id:mine.id,undo:mine.op,...mine.item,value,over:[mine.id,...mine.tried.slice(-OVER)],again:crypto.randomUUID(),grant:mine.session.journal.generation};
          (op.over??=[]).push(mine.typed);
          void sure(mine);
        }
      }
    }
    // What was refused there is settled by that, once the journal has it. But only its writer can settle it,
    // and somebody else may be here by now, or its grant may have ended. That is asked as with "Dismiss".
    // If nobody can tell, the refusal stays, for them to decide about.
    if(newer.size) void Promise.all([ctx.attest(session),session.writing]).then(async([still])=>{
      if(still?.() && !session.frozen) for(const again of newer) await session.dismiss(again).catch(()=>{});
      if(stays(session)) draw();
    });
  }
  const noteTried=mine=>{ if(!mine.tried.includes(mine.typed.again)) mine.tried.push(mine.typed.again); };
  /** What was written over an undoing and is not settled, from before the page was loaded again. Nobody
      knows whether the room was asked then to put it on top: the answer may have got lost, and the change
      may not be here yet. So what is written from now on may go on top of that one as well. */
  function adopt() {
    const {session}=ctx;
    for(const claim of session.claims.values()) if(!claim.settled && ![...watched].some(mine=>mine.id===claim.id && mine.session===session)) {
      const {id,undo,target,cell,over,again}=claim, tried=[...new Set([...over??[],again])].filter(one=>one && one!==id);
      const mine={session,item:{target,cell},op:undo,id,typed:claim,wrote:true,tried,wanted:false,asked:true,done:false,note:undefined};
      watched.add(mine);
      void sure(mine);
    }
    draw();
  }
  /** False if nobody waits for it any more: the document is closed, or this person may not edit it.
      Somebody who waits for a place among those who edit still may. */
  const on=mine=>watched.has(mine) && stays(mine.session) && !(mine.session.role && !writes(mine.session.role) && !mine.session.waiting);
  function drop(mine) {
    watched.delete(mine);
    mine.note?.remove();
  }
  /** Goes on with what the same person wrote over it in another tab, if there is something. */
  async function follow(mine) {
    const {session,typed}=mine, found=await session.newer(mine.id);
    // What was written here meanwhile is newer still.
    if(!found || typed!==mine.typed) return false;
    mine.tried=[...new Set([...mine.tried,typed.again,...found.over])].filter(one=>one!==mine.id && one!==found.again);
    mine.typed=found;
    return true;
  }
  /** What was written over an undoing knew nothing of it, and may have lost to it only by the clock. So
      once the room has it, the room is asked to put it on top. It looks itself what the cell has from by
      then, and writes in the same step: what anybody else wrote there stays, also the same words. This
      page cannot tell, for what is newer may still be on its way. It does not matter here whether the
      undoing was ever answered. If it was not done before this was written, it never will be. If the
      room refuses, this person is told so and decides: see `refusals`. */
  async function sure(mine) {
    if(mine.sure) return;
    mine.sure=true;
    const {session}=mine;
    for(let wait=250;on(mine);await sleep(wait)) {
      if(!may() || ctx.locked() || session.owing(mine.id)) continue;
      // Something may have been written here while the journal was read, or somebody ends the sharing.
      if(await follow(mine) || !may() || ctx.locked() || session.owing(mine.id)) continue;
      if(!on(mine)) break;
      // The right that it was written under has ended, and it has ended with that.
      if(!session.claims.has(mine.id)) break;
      const {typed}=mine;
      let rev=0, refused;
      noteTried(mine);
      try { ({rev}=await session.recover(typed)); }
      catch(error) {
        refused=final(error);
        if(!refused) { wait=Math.min(wait*2,30000); continue; }
        rev=error.rev??0;
      }
      wait=250;
      // Before it is here, what is written in the cell may lose to this as well. Nor can anybody see
      // yet what was kept instead.
      while(on(mine) && typed===mine.typed && !(session.synced && session.rev>=rev)) await sleep(50);
      if(typed!==mine.typed) continue;
      if(!on(mine)) break;
      // The other tab may have written it while the room was asked for this one.
      if(await follow(mine) || typed!==mine.typed) continue;
      if(!on(mine) || !session.claims.has(mine.id)) break;
      if(!refused) { void session.settleClaim(mine.id); break; }
      await session.refuse(mine.id,refused);
      if(typed!==mine.typed) {
        // The same as in `edited`.
        if((await ctx.attest(session))?.()) await session.dismiss(typed.again).catch(()=>{});
        if(stays(session)) draw();
        continue;
      }
      console.debug("live.cell.unapplied",{why:refused});
      if(stays(session)) draw();
      break;
    }
    drop(mine);
  }
  /** A change of the room is here. If it is an undoing and nothing was written over it, that is all:
      what is written from now on knows of it. */
  function arrived({id}) {
    for(const mine of watched) if(mine.id===id && mine.session===ctx.session && !mine.typed) {
      mine.done=true;
      // It was done although the answer got lost.
      if(!mine.wanted) drop(mine);
    }
  }
  function offer(mine,words) {
    const note=mine.note=undoing=toast(panel,words,()=>{ if(!mine.wanted) void back(mine,note); return false; });
  }
  async function back(mine,note) {
    const {session,item}=mine, end=words=>{
      // What was written over it is settled by itself: see `sure`.
      if(!mine.typed) drop(mine);
      note.remove();
      if(words) toast(panel,words);
    };
    // Nothing is undone while somebody ends the sharing. If that fails, it is still offered.
    if(!on(mine) || !may() || ctx.locked()) return;
    const changed=tr("This cell was changed meanwhile. Nothing was undone.","تغيّرت هذه الخلية في هذه الأثناء. لم يُتراجع عن شيء.");
    if(mine.wrote) return end(changed);
    mine.wanted=mine.asked=true;
    reword(note.firstChild,tr("Undoing as soon as the change is here…","سيتم التراجع فور وصول التغيير…"));
    note.querySelector("button").setAttribute("aria-disabled","true");
    let rev;
    // Asked again under the same number, it is done once.
    try { ({rev}=await session.undoSettled(item,mine.op,mine.id)); }
    catch(error) {
      if(!on(mine)) return;
      mine.wanted=false;
      if(mine.done) return end();
      if(error.reason==="changed") return end(changed);
      if(["400","404"].includes(error.message)) return end(tr("This cannot be undone here. Nothing was changed.","لا يمكن التراجع عن هذا هنا. لم يتغيّر شيء."));
      // Something newer is there. Whether it was undone or not, that is settled by itself.
      if(mine.typed) return end();
      note.remove();
      return offer(mine,tr("That did not work. Try again.","تعذّر إكمال الطلب. أعد المحاولة."));
    }
    // It may come by itself, which `arrived` hears of, or in a newer copy of the whole document.
    while(on(mine) && !mine.typed && !mine.done && !(session.synced && session.rev>=rev)) await sleep(50);
    mine.wanted=false;
    end();
  }
  const other=press("btn-other","",run(async()=>{
    const {session}=ctx, item=here(), {target,cell}=item;
    const mine={session,item:{target,cell},op:undefined,id:crypto.randomUUID(),typed:undefined,wrote:false,tried:[],wanted:false,asked:false,done:false,note:undefined};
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

  // ---- What was not applied ----
  // It is in what shows the document, so nobody sees it who may not see that.
  const refusals=el("section",null,"juice refused-changes");
  refusals.setAttribute("aria-label",tr("Changes that were not applied","تغييرات لم تُطبَّق"));
  // While nobody has confirmed that its writer is here and may still edit, this stands in its place.
  const covered=el("section",null,"juice refused-changes"), cover=el("div",null,"refused-change"), uncover=el("div",null,"conflict-actions");
  covered.setAttribute("aria-label",tr("Hidden changes","تغييرات مخفية"));
  uncover.append(press("btn-other",tr("Show what was not applied","إظهار ما لم يُطبَّق"),()=>void ctx.vouch(true)));
  cover.append(el("p",tr("Changes that were not applied are hidden until your account and your right to edit are confirmed.","التغييرات التي لم تُطبَّق مخفية حتى يتم التأكد من حسابك ومن صلاحيتك للتعديل."),"conflict-desc"),uncover);
  covered.append(cover);
  // `proven` after that, for the refusals in `seen`. Another one is asked about first.
  let told="", proven=false, seen=new Set();
  const acting=new WeakSet();
  /** A refusal for its size does not say what is too large: the change or the whole document. */
  function notice(item) {
    const {again,target,cell,value:mine,refused}=item;
    const box=el("div",null,"refused-change"), name=cellName(...spot(cell)), buttons=el("div",null,"conflict-actions"), {session}=ctx;
    const said=el("p",tr("Your change to "+name+" was not applied. ","لم يُطبَّق تغييرك في "+name+". ")+(refused==="size"?
      mine===null?tr("The document may be full. The shared value was kept. Make room in it, then try again.","قد يكون المستند ممتلئًا. أُبقيت القيمة المشتركة. أفسح مجالًا فيه ثم أعد المحاولة."):
      tr("The change may be too long, or the document may be full. The shared value was kept. Copy your change and write it again in a shorter form, or make room in the document and try again.",
        "قد يكون التغيير أطول من اللازم، أو قد يكون المستند ممتلئًا. أُبقيت القيمة المشتركة. انسخ تغييرك واكتبه من جديد بصيغة أقصر، أو أفسح مجالًا في المستند ثم أعد المحاولة."):
      tr("The shared value was kept.","أُبقيت القيمة المشتركة.")),"conflict-desc");
    said.setAttribute("role","status");
    box.append(said);
    // This card may be about something that is decided by now, and somebody else may be looking at it.
    const still=()=>session===ctx.session && session.refused.get(again)===item && item.refused===refused && proven && may();
    /** Only its writer decides, and one thing at a time. */
    const act=fn=>run(async()=>{
      if(acting.has(item)) return;
      acting.add(item);
      try { await ctx.confirm(still); await fn(); }
      finally { acting.delete(item); }
    });
    if(mine!==null) {
      const pill=el("p",mine,"formula-pill");
      pill.dir="auto";
      box.append(pill);
      buttons.append(press("btn-keep",mine.startsWith("=")?tr("Copy my formula","نسخ صيغتي"):tr("Copy my value","نسخ قيمتي"),run(async()=>{
        // Some browsers only copy in the moment of the press. So that begins at once, and gets the
        // words when it is known that their writer is here, or never.
        const sure=ctx.confirm(still), words=sure.then(()=>new Blob([mine],{type:"text/plain"}));
        words.catch(()=>{});
        try {
          if(navigator.clipboard.write && globalThis.ClipboardItem) await navigator.clipboard.write([new ClipboardItem({"text/plain":words})]);
          else { await sure; await navigator.clipboard.writeText(mine); }
        } catch {
          (await sure)();
          if(!pill.isConnected) throw Error("409");
          getSelection().selectAllChildren(pill);
          return void toast(panel,tr("It is selected. Copy it with the keyboard.","النص محدّد. انسخه بلوحة المفاتيح."));
        }
        toast(panel,tr("Copied","تم النسخ"));
      })));
    } else if(ctx.node(target)) buttons.append(press("btn-keep",tr("Review my clear","مراجعة إفراغي للخلية"),act(()=>{
      const at=cellNumber(...spot(cell));
      ctx.shown?.show({target,start:at,end:at});
    })));
    // Over somebody else's newer value it is never put by itself.
    if(refused!=="changed") buttons.append(press("btn-other",tr("Try again","إعادة المحاولة"),act(async()=>{ await session.askAgain(again); draw(); })));
    buttons.append(press("btn-dismiss",tr("Dismiss","تجاهل"),act(async()=>{ await session.dismiss(again); draw(); })));
    box.append(buttons);
    return box;
  }
  function tell() {
    const {shown}=ctx, items=shown && may()?[...ctx.session.refused.values()]:[], fresh=items.some(({again})=>!seen.has(again));
    if(fresh || !items.length) proven=false;
    seen=new Set(items.map(({again})=>again));
    const box=proven?refusals:covered, other=proven?covered:refusals, inside=other.contains(document.activeElement);
    const now=proven?JSON.stringify(items.map(({again,refused,target})=>[again,refused,!!ctx.node(target)])):"";
    if(now!==told) refusals.replaceChildren(...proven?items.map(notice):[]);
    told=now;
    other.remove();
    if(!items.length) box.remove();
    else if(box.parentNode!==shown.root) shown.root.prepend(box);
    if(inside && items.length) box.querySelector("button")?.focus({preventScroll:true});
    if(!fresh) return;
    ctx.unsure();
    void ctx.vouch();
  }

  function draw() {
    tell();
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
    /** Whether `value`, written in this cell, has to outlast another one that this person wrote there
        before and that may still go on top of what it reads now. */
    outlasts:(target,cell,value)=>[...watched].some(({session,item,typed})=>session===ctx.session && typed && item.target===target && item.cell===cell && typed.value!==value),
    /** Whether something is still to be undone, or it is not known yet whether what was written since is
        still there after it. */
    waiting:()=>[...watched].some(({wanted,typed})=>wanted || !!typed),
    /** Whether this person has still to decide about a change that the room refused. It is on the device. */
    refused:()=>!!ctx.session?.refused.size,
    veil(){ proven=false; tell(); },
    unveil(){ proven=true; tell(); },
    /** Whether there is something that waits for that proof. */
    veiled:()=>covered.isConnected,
    /** After others wrote: at most once in a while, however much they write. */
    soon(){ if(may()) timer??=setTimeout(()=>{ timer=undefined; refresh(); },800); },
    clear(){ clearTimeout(timer); timer=undefined; turn++; list=[]; later.clear(); card.remove(); refusals.remove(); covered.remove(); refusals.replaceChildren(); told=""; proven=false; seen=new Set(); undoing?.remove(); undoing=undefined; watched.clear(); }};
}
