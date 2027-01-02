// Calling somebody in a comment by their name, and the list of comments that call this person.
import { arrange, el, tr } from "./live-view.mjs";
import { ICONS, avatar, picture, press, roleName, windowOf } from "./live-tools.mjs";

// What is typed after an @ that begins a word: an address in the text is no name.
const BEGUN=/(?:^|[^\p{Alphabetic}\p{N}_.@:-])@([\p{Alphabetic}\p{N}_.:-]*)$/u;
const SHOWN=8;
/** Whom the letters before the caret may mean, or null if no name is being written there. */
export function candidates(text,caret,people) {
  const typed=BEGUN.exec(text.slice(0,caret))?.[1].toLowerCase();
  if(typed===undefined) return null;
  const found=people.filter(({you})=>!you).filter(({handle,role})=>handle.startsWith(typed) || typed && roleName(role).toLowerCase().startsWith(typed));
  return {from:caret-typed.length-1,found:found.sort((a,b)=>Number(b.online)-Number(a.online)).slice(0,SHOWN)};
}
/** The text with a whole name in it, and where the caret is then. */
export function insert(text,from,caret,handle) {
  const rest=text.slice(caret), name="@"+handle+(rest.startsWith(" ")?"":" ");
  return {text:text.slice(0,from)+name+rest,caret:from+name.length+(rest.startsWith(" ")?1:0)};
}
/** A comment with the names in it set apart. What it says stays exactly the same. */
export const said=text=>text.split(/(?<![\p{Alphabetic}\p{N}_.@:-])(@[0-9a-f]{12})(?![0-9a-z_])/u).map((part,i)=>i%2?el("span",part,"mention-chip"):part);

/** Offers names in a field while one is typed. Gives the box that has the field and the list.
    The field keeps the focus all the time, so typing never stops. */
export function mentionable(input,people) {
  const box=el("div",null,"juice mention-field"), menu=el("div",null,"mention-menu"), id="live-names-"+crypto.randomUUID();
  menu.id=id;
  menu.hidden=true;
  menu.setAttribute("role","listbox");
  menu.setAttribute("aria-label",tr("People","الأشخاص"));
  for(const [key,value] of Object.entries({role:"combobox","aria-autocomplete":"list","aria-expanded":"false","aria-controls":id})) input.setAttribute(key,value);
  let options=[], at=0, from=0, turn=0;
  const close=()=>{ turn++; menu.hidden=true; options=[]; input.setAttribute("aria-expanded","false"); input.removeAttribute("aria-activedescendant"); };
  function mark(next) {
    at=(next+options.length)%options.length;
    for(const [i,{node}] of options.entries()) { node.classList.toggle("active",i===at); node.setAttribute("aria-selected",String(i===at)); }
    input.setAttribute("aria-activedescendant",options[at].node.id);
    options[at].node.scrollIntoView({block:"nearest"});
  }
  function take({handle}) {
    const made=insert(input.value,from,input.selectionStart,handle);
    input.value=made.text;
    input.setSelectionRange(made.caret,made.caret);
    close();
    input.focus();
  }
  async function look() {
    const mine=++turn;
    if(!candidates(input.value,input.selectionStart,[])) return close();
    const all=await people().catch(()=>[]);
    if(mine!==turn || document.activeElement!==input) return;
    const now=candidates(input.value,input.selectionStart,all);
    if(!now?.found.length) return close();
    from=now.from;
    options=now.found.map((person,i)=>{
      const node=el("div",null,"mention-option"), left=el("span",null,"mention-option-left"), name=el("bdi",person.handle);
      node.id=id+"-"+i;
      node.setAttribute("role","option");
      left.append(avatar(person.handle),name);
      node.append(left,el("span",roleName(person.role),"mention-role"));
      // Before the field would lose the focus.
      node.addEventListener("mousedown",event=>{ event.preventDefault(); take(person); });
      return {node,person};
    });
    menu.replaceChildren(...options.map(({node})=>node));
    menu.hidden=false;
    input.setAttribute("aria-expanded","true");
    // The field is often at the lower edge of what can be seen, and the list is under it.
    menu.scrollIntoView({block:"nearest"});
    mark(0);
  }
  input.addEventListener("input",event=>{ if(!event.isComposing) look(); });
  input.addEventListener("compositionend",look);
  input.addEventListener("click",look);
  input.addEventListener("blur",close);
  // Ahead of the key that sends the comment.
  box.addEventListener("keydown",event=>{
    if(menu.hidden || event.isComposing) return;
    const {key}=event;
    if(key==="ArrowDown") mark(at+1);
    else if(key==="ArrowUp") mark(at-1);
    else if(key==="Enter" || key==="Tab" && !event.shiftKey) take(options[at].person);
    else if(key==="Escape") close();
    else return;
    event.preventDefault();
    event.stopPropagation();
  },true);
  box.append(input,menu);
  return box;
}

/** The comments that name this person and that they have not seen, with a number for the button. */
export function inbox({panel,ctx,run,go,changed}) {
  let list=[], more=null, view=null, body=null, turn=0;
  const count=()=>more?list.length+"+":list.length>99?"99+":String(list.length);
  const tell=()=>{ changed(list.length?count():""); if(view?.open) draw(); };
  async function refresh() {
    const mine=++turn, {session}=ctx;
    if(!session || session.over || !session.synced) return;
    const page=await session.mentionPage().catch(()=>null);
    if(!page || mine!==turn || session!==ctx.session) return;
    list=page.mentions;
    more=page.nextCursor;
    tell();
  }
  async function seen(item) {
    const {session}=ctx;
    await session.seen(item.comment);
    if(session!==ctx.session || session.over) return;
    list=list.filter(({comment})=>comment!==item.comment);
    console.debug("live.mention.seen",{left:list.length});
    tell();
    if(!list.length && more) await refresh();
  }
  const rows=new Map();
  function draw() {
    const threads=new Map(ctx.session.threads.map(thread=>[thread.id,thread]));
    arrange(body,[...list.length?list.map(item=>{
      if(rows.has(item.comment)) return rows.get(item.comment);
      const thread=threads.get(item.thread), said=thread && (item.comment===thread.id?thread:thread.replies.find(reply=>reply.id===item.comment));
      const row=el("div",null,"inbox-item"), top=el("div",null,"inbox-item-top"), open=press("inbox-open",null,run(async()=>{ view.close(); go(item); await seen(item); }));
      top.append(el("strong",said?said.actor.slice(0,6):tr("Comment","تعليق")),picture("juice-icon",tr("Mark as read","تعليم كمقروء"),ICONS.check,run(()=>seen(item))));
      const words=el("span",said?.text??tr("This comment is gone.","لم يعد هذا التعليق موجودًا."));
      words.dir="auto";
      open.append(words);
      row.append(top,open);
      rows.set(item.comment,row);
      return row;
    }):[empty],...more?[further]:[]]);
  }
  const empty=el("p",tr("No unread mentions","لا إشارات غير مقروءة"),"drawer-sub");
  const further=press("btn-outline",tr("Show more","عرض المزيد"),run(async()=>{
    const page=await ctx.session.mentionPage(more);
    list=[...list,...page.mentions.filter(({comment})=>!list.some(item=>item.comment===comment))];
    more=page.nextCursor;
    tell();
  }));
  return {refresh,
    clear(){ turn++; list=[]; more=null; rows.clear(); view?.close(); changed(""); },
    open(){ rows.clear(); view=windowOf(panel,"drawer",tr("Unread mentions","إشارات غير مقروءة")); body=view.body; body.classList.add("inbox-list"); draw(); return refresh(); }};
}
