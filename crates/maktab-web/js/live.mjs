// The panel of a shared document. The launcher asks for it when somebody shares a document or
// opens a shared one, so the cold start carries nothing of it.
import { cellPlace } from "./live-document.mjs";
import { Session, edits, isOf } from "./live-session.mjs";
import { generationOf, held, holding, holds, previous, provision, projectionJournal, writerOf } from "./live-journal.mjs";
import { blank, read, formats, exportFile, convertLocal, nativeSource, nativeFormats, exportNative } from "./live-files.mjs";
import { openAccess } from "./live-access.mjs";
import { openCompany, openOrganizations } from "./live-company.mjs";
import { conflicts } from "./live-conflicts.mjs";
import { openHistory } from "./live-history.mjs";
import { inbox, mentionable, said } from "./live-mentions.mjs";
import { ICONS, icon, picture, press, toast } from "./live-tools.mjs";
import { action, arrange, cellName, color, el, input, reword, tr, view } from "./live-view.mjs";

/** `actor` is whom the request is meant for. The server refuses it if somebody else is signed in. */
const request=(path,body,signal,actor)=>timely(fetch(path,{method:body?"POST":"GET",headers:{"content-type":"application/json",...actor && {"live-actor":actor}},
  body:body?JSON.stringify(body):undefined,signal,credentials:"same-origin",cache:"no-store",redirect:"error"}),signal);
/** Some browsers call it an abort when the time was up. The signal knows which of the two it was. */
const timely=(work,signal)=>work.catch(error=>{ throw signal?.aborted?signal.reason:error; });
/** Another document has taken the place of the one that this was about. Nobody has to hear of that. It has a name
    of its own, because a request that broke off can be called an abort too, and has to be told. */
class Superseded extends Error {}
/** Whoever closes the window for a file has changed their mind. */
const silent=error=>error instanceof Superseded || error.name==="AbortError";
/** Refusals that say more than their number. */
const WORDED={issuer:"issuer",mfa:"mfa",secret:"secret"};
async function api(path,body,signal,actor) {
  const response=await request(path,body,signal,actor);
  if(!response.ok) {
    const {error:reason,field}=await response.json().catch(()=>null)??{};
    throw Object.assign(Error(Object.hasOwn(WORDED,reason)?WORDED[reason]:String(response.status)),{reason,field,actor:response.headers.get("live-actor")});
  }
  return timely(response.json(),signal);
}
/** What may be needed to sign out or to come back is not waited for without an end. */
const roomInfo=(id,actor)=>api("/v1/live/"+id+"/room",undefined,AbortSignal.timeout(20000),actor);
const once=fn=>{ let running; return ()=>running??=fn().catch(error=>{ running=undefined; throw error; }); };
const STATUS={saved:["Saved","تم الحفظ"],local:["Saved on this device","تم الحفظ على هذا الجهاز"],offline:["Offline","غير متصل"],
  revoked:["No longer shared","لم تعد المشاركة متاحة"],conflict:["Not saved","لم يتم الحفظ"],pending:["Saving…","جارٍ الحفظ…"]};
const WRONG={
  journal:["Local storage failed. Save a separate copy before closing this tab.","تعذّر الحفظ على هذا الجهاز. احفظ نسخة مستقلة قبل إغلاق علامة التبويب."],
  loss:["Some changes cannot be preserved. Save a copy without history instead.","يتعذّر الاحتفاظ ببعض التغييرات. احفظ نسخة بدون سجلّ."],
  unsafe:["The editor refused this export. For a protected PDF, save the notes as XFDF.","رفض المحرّر التصدير. احفظ ملاحظات ملف PDF المحمي بصيغة XFDF."],
  integrity:["The original file could not be verified.","تعذّر التحقق من الملف الأصلي."],
  changed:["The copy could not be verified. Nothing was saved.","تعذّر التحقق من النسخة. لم يُحفظ شيء."],
  403:["You have no access to this document.","لا تملك صلاحية الوصول إلى هذا المستند."],
  401:["Sign in, then try again.","سجّل الدخول ثم أعد المحاولة."],
  422:["This account belongs to another organization.","ينتمي هذا الحساب إلى مؤسسة أخرى."],
  same:["The document already looks like this version.","المستند مطابق لهذا الإصدار بالفعل."],
  newer:["Somebody changed the document. Check the preview again, then restore.","غيّر شخص آخر المستند. راجع المعاينة من جديد ثم استعد الإصدار."],
  settled:["Somebody else has already decided this.","حسم شخص آخر هذا الأمر بالفعل."],
  long:["This log is too long to check in the browser.","هذا السجل أطول من أن يُتحقق منه في المتصفح."],
  mfa:["Sign in with a second factor for this.","سجّل الدخول بعامل تحقق ثانٍ من أجل هذا."],
  secret:["The client secret is not set up on the server yet.","لم يُضبط سر العميل على الخادم بعد."],
  issuer:["The issuer did not answer as an identity provider.","لم تستجب جهة الإصدار بوصفها مزوّد هوية."],
  409:["The document changed meanwhile. Try again.","تغيّر المستند في هذه الأثناء. أعد المحاولة."],
  413:["This document is too large to share.","هذا المستند أكبر من أن تتم مشاركته."],
  429:["You have reached your limit for shared documents.","وصلت إلى الحد الأقصى للمستندات المشتركة."],
  budget_exceeded:["The shared document is full. This change was not made.","المستند المشترك ممتلئ. لم يتم هذا التغيير."],
  invalid:["This value is not possible here.","هذه القيمة غير ممكنة هنا."],
  unreadable:["This file could not be read.","تعذّرت قراءة هذا الملف."],
  unsupported:["This kind of file cannot be shared yet.","لا يمكن مشاركة هذا النوع من الملفات بعد."],
  noOriginal:["The original file cannot be shared here. Nothing was uploaded.","لا يمكن مشاركة الملف الأصلي هنا. لم يُرفع أي شيء."],
  offerChanged:["Your account or sharing options changed. Nothing was uploaded. Review the options and try again.",
    "تغيّر حسابك أو تغيّرت خيارات المشاركة. لم يُرفع أي شيء. راجع الخيارات وأعد المحاولة."],
  accountChanged:["Another account is signed in now. Nothing was shared. Check the account, then try again.",
    "سُجّل الدخول الآن بحساب آخر. لم تتم مشاركة أي شيء. تحقق من الحساب ثم أعد المحاولة."],
  whose:["Your account was still being checked. Nothing was shared. Try again.","كان حسابك لا يزال قيد التحقق. لم تتم مشاركة أي شيء. أعد المحاولة."],
  reopened:["The panel was opened again meanwhile. Nothing was shared. Try again.","فُتحت اللوحة من جديد في هذه الأثناء. لم تتم مشاركة أي شيء. أعد المحاولة."],
  turned:["The sign-in changed meanwhile. Try again.","تغيّر تسجيل الدخول في هذه الأثناء. أعد المحاولة."],
  unsent:["The document is not fully saved yet. Wait until it says “Saved”, then sign out.","لم يكتمل حفظ المستند بعد. انتظر حتى تظهر «تم الحفظ» ثم سجّل الخروج."],
  copy:["Save or discard your unsent edits first, then sign out.","احفظ تعديلاتك التي لم تُرسل أو تجاهلها أولًا، ثم سجّل الخروج."],
  draft:["Send or clear the comment you are writing, then sign out.","أرسل التعليق الذي تكتبه أو امسحه، ثم سجّل الخروج."],
  entry:["Something that you typed in this document was not entered yet. Press Enter there to keep it, or Escape to leave the cell as it was, then sign out.",
    "كتبت شيئًا في هذا المستند ولم تُدخله بعد. اضغط Enter هناك للاحتفاظ به، أو Escape لتبقى الخلية كما كانت، ثم سجّل الخروج."],
  tabs:["A shared document is open in another tab. There, press Enter to keep what you are still typing, or Escape to leave the cell as it was. Wait until it says “Saved” and send or clear your comments. Then close the whole tab, not only this panel, and sign out here.",
    "يوجد مستند مشترك مفتوح في علامة تبويب أخرى. اضغط Enter هناك للاحتفاظ بما ما زلت تكتبه، أو Escape لتبقى الخلية كما كانت. انتظر حتى تظهر «تم الحفظ» وأرسل تعليقاتك أو امسحها. ثم أغلق علامة التبويب كلها، لا هذه اللوحة فقط، وسجّل الخروج من هنا."],
  opening:["A document is still opening. Wait until it is open, then sign out.","ما زال مستند قيد الفتح. انتظر حتى يُفتح ثم سجّل الخروج."],
  leaving:["Another tab is signing out. Try again in a moment.","تسجيل الخروج جارٍ في علامة تبويب أخرى. أعد المحاولة بعد لحظات."],
  locks:["This browser cannot check your other tabs for unsent work, so signing out here is not safe. You are still signed in. Update the browser, then sign out.",
    "لا يستطيع هذا المتصفح التحقق من وجود عمل لم يُرسل في علامات التبويب الأخرى، لذا فتسجيل الخروج هنا غير آمن. ما زلت مسجّل الدخول. حدّث المتصفح ثم سجّل الخروج."],
  unsure:["The server has not confirmed the sign-out. Editing is paused here, because it may still take effect.","لم يؤكد الخادم تسجيل الخروج. التحرير متوقف هنا لأنه قد يسري لاحقًا."],
  lock:["This tab could not reserve a place for the document, so it was not opened. Nothing was lost. Try again.","تعذّر على علامة التبويب هذه حجز مكان للمستند، لذا لم يُفتح. لم يُفقد شيء. أعد المحاولة."],
  place:["Select the words that your suggestion replaces, then send it again.","حدّد الكلمات التي يحل اقتراحك محلها، ثم أرسله من جديد."],
  owner:["Sign in with the account that wrote this and can still open the document, then try again.","سجّل الدخول بالحساب الذي كتب هذا ولا يزال بإمكانه فتح المستند، ثم أعد المحاولة."],
  unproven:["It cannot be confirmed that the account that is signed in now wrote this. It stays in this tab, and its words are not shown.","لا يمكن التأكد من أن الحساب المسجّل دخوله الآن هو الذي كتب هذا. سيبقى في علامة التبويب هذه، ولن تُعرض كلماته."],
  identity:["Could not check who is signed in, so nothing was shown, saved or deleted. Try again when you are online.",
    "تعذّر التحقق من الحساب المسجّل دخوله، لذا لم يُعرض شيء ولم يُحفظ ولم يُحذف. أعد المحاولة عند الاتصال بالإنترنت."],
  unchecked:["Could not check who is signed in, so nobody was signed out. Try again when you are online.",
    "تعذّر التحقق من الحساب المسجّل دخوله، لذا لم يُسجّل خروج أحد. أعد المحاولة عند الاتصال بالإنترنت."],
  outdated:["Signing out here is not available yet: this server cannot make sure that only your own sign-in ends. You are still signed in. Try again later, or ask whoever runs it to update it.",
    "تسجيل الخروج من هنا غير متاح بعد: لا يستطيع هذا الخادم ضمان إنهاء تسجيل دخولك أنت وحده. ما زلت مسجّل الدخول. أعد المحاولة لاحقًا أو اطلب تحديثه ممن يديره."],
  signout:["Could not confirm the sign-out. You may still be signed in. Try again.","تعذّر التأكد من تسجيل الخروج. ربما لا تزال مسجّل الدخول. أعد المحاولة."],
  nothing:["No document is open.","لا يوجد مستند مفتوح."],
  partial:["Not all of your latest edits could be read. Save the document and choose the file.","تعذّرت قراءة كل تعديلاتك الأخيرة. احفظ المستند ثم اختر الملف."]};

// One tab stop per group. Hidden choices never receive keyboard focus.
function choices(group,role,changed) {
  const state=role==="tab"?"aria-selected":"aria-checked";
  function select(item,focus=false) {
    for(const child of group.children) {
      child.tabIndex=child===item?0:-1;
      child.setAttribute(state,String(child===item));
    }
    changed(item);
    if(focus) item.focus();
  }
  group.setAttribute("role",role==="tab"?"tablist":"radiogroup");
  group.onclick=event=>{
    const item=event.target.closest("button");
    if(item && !item.hidden) select(item,true);
  };
  group.onkeydown=event=>{
    const items=[...group.children].filter(child=>!child.hidden), index=items.indexOf(event.target);
    if(index<0) return;
    const next=getComputedStyle(group).direction==="rtl"?-1:1;
    const step={ArrowLeft:-next,ArrowRight:next,...role==="radio" && {ArrowUp:-1,ArrowDown:1}}[event.key];
    if(!step && event.key!=="Home" && event.key!=="End") return;
    event.preventDefault();
    select(event.key==="Home"?items[0]:event.key==="End"?items.at(-1):items[(index+step+items.length)%items.length],true);
  };
  return select;
}
const historyNotice=()=>tr("Editors can see earlier changes, including deleted text.",
  "يمكن للمحررين رؤية التغييرات السابقة، بما في ذلك النص المحذوف.");

/** `loro`, `wasm` and `recovery` are the pinned files that are only loaded when they are needed. */
export function mount({loro,wasm,recovery},launch) {
  const label=()=>tr("Share","مشاركة");
  const panel=el("dialog",null,"live-panel"), head=el("header"), title=el("h2"), status=el("output"), people=el("div",null,"live-people");
  const message=el("p",null,"live-message"), content=el("div",null,"live-content"), side=el("aside"), comments=el("section"), admin=el("section");
  panel.setAttribute("aria-label",label());
  status.setAttribute("role","status");
  message.setAttribute("role","alert");
  status.setAttribute("aria-live","polite");
  const headTools=el("div",null,"juice live-head-tools");
  headTools.setAttribute("role","group");
  headTools.setAttribute("aria-label",tr("Tools","أدوات"));
  const shut=action(tr("Close","إغلاق"),()=>panel.close());
  head.append(title,status,headTools,shut);
  const downloads=el("section");
  side.append(downloads);
  const shareHead=el("div",null,"live-share-head"), presence=el("span",null,"live-presence");
  shareHead.append(el("span",label()),presence);
  const tabs=el("div",null,"live-share-tabs"), panes=[];
  tabs.setAttribute("aria-label",label());
  const personIcon="M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2 M13 7a4 4 0 1 1-8 0 4 4 0 1 1 8 0";
  for(const [id,name,path] of [["room",tr("Room","الغرفة")],["people",tr("People","الأشخاص"),personIcon],
    ["invite",tr("Invite","دعوة"),personIcon+" M20 8v6 M17 11h6"]]) {
    const tab=el("button",name), pane=el("div",null,"live-pane");
    tab.type="button";
    if(path) tab.prepend(icon(path));
    tab.id="live-tab-"+id;
    pane.id="live-pane-"+id;
    tab.setAttribute("role","tab");
    tab.setAttribute("aria-controls",pane.id);
    pane.setAttribute("role","tabpanel");
    pane.setAttribute("aria-labelledby",tab.id);
    tabs.append(tab);
    panes.push(pane);
  }
  const [roomPane,peoplePane,invitePane]=panes;
  // What a refused sign-out shows, and asks about it. `prompt` is about one draft, and ends as soon as
  // anything else is: see `withdraw`. `turn` is another one whenever the user has gone on to something
  // else, and `visit` lasts until the panel closes. An answer that was asked for before comes too late.
  // The panel tells of its end only later, so a visit that is not over yet looks for itself.
  const visiting=()=>({ended:false,get over(){ return this.ended || !panel.open; }});
  let prompt=null, turn={visit:visiting()};
  const selectTab=choices(tabs,"tab",tab=>{
    lapse();
    for(const pane of panes) pane.hidden=pane.id!==tab.getAttribute("aria-controls");
  });
  const details=el("div",null,"live-room-details"), access=el("p"), self=el("p"), stopArea=el("section"), revoke=el("section");
  details.append(el("h3"),access,el("p",historyNotice(),"live-disclosure"));
  peoplePane.append(el("h3",tr("In this room","في هذه الغرفة")),self,people,revoke);
  invitePane.append(admin);
  const top=el("div",null,"live-top"), heldBox=el("div",null,"live-held"), others=el("div",null,"live-others");
  others.setAttribute("role","status");
  top.append(message,others,heldBox);
  panel.append(head,top,content,side);
  document.body.append(panel);
  // The application under the panel has shortcuts of its own. Here they mean nothing.
  const isolated=["keydown","keyup","keypress","beforeinput","input","copy","cut","paste"];
  for(const event of isolated) panel.addEventListener(event,e=>e.stopPropagation());
  // When focus falls outside the open modal (for example, a focused control is removed or made
  // inert), events target the page behind it and never pass through `panel`. Contain them at
  // `window` only while `panel` is the active modal, leaving `panel` and modals above it untouched.
  let guard=null;
  const under=new Set(), watchUnder=new MutationObserver(records=>{ for(const {target} of records) under.delete(target); });
  const inPanel=event=>event.composedPath?.().includes(panel) || (event.target instanceof Node && panel.contains(event.target));
  const otherModal=()=>{
    if(under.size) for(const {target} of watchUnder.takeRecords()) under.delete(target);
    return [...document.querySelectorAll("dialog:modal")].some(box=>!panel.contains(box) && !under.has(box));
  };
  // Match `commands.rs::step_key`: Ctrl/Cmd+Z, Ctrl/Cmd+Shift+Z, and Ctrl+Y (not Cmd+Y,
  // Ctrl+Shift+Y, Alt, both modifiers, or composing).
  const isUndo=event=>{
    if(event.isComposing || event.altKey || event.ctrlKey===event.metaKey) return false;
    const {key,code}=event, letter=typeof key==="string" && /^[a-z0-9]$/i.test(key)?key.toLowerCase():{KeyZ:"z",KeyY:"y"}[code];
    return letter==="z" || (letter==="y" && event.ctrlKey && !event.shiftKey);
  };
  // When focus fell outside the active modal (e.g. a removed control at the end of the panel left
  // the browser's sequential focus starting point past the last stop), recover focus into the
  // topmost modal inside `panel` on plain Tab / Shift+Tab without affecting in-panel navigation.
  const TABBABLE='a[href],area[href],button,input:not([type="hidden"]),select,textarea,summary,[contenteditable]:not([contenteditable="false"]),[tabindex]';
  const activeScope=()=>[...panel.querySelectorAll("dialog:modal")].at(-1)??panel;
  function recoverFocus(scope,backward) {
    const stops=[...scope.querySelectorAll(TABBABLE)].filter(node=>{
      if(node.tabIndex<0 || node.matches(":disabled") || node.closest("[hidden],[inert]")) return false;
      if(!node.getClientRects().length) return false;
      const {visibility}=getComputedStyle(node);
      return visibility!=="hidden" && visibility!=="collapse";
    });
    for(const node of backward?stops.reverse():stops) {
      node.focus();
      if(scope.contains(document.activeElement)) return true;
    }
    return false;
  }
  const contain=event=>{
    if(!panel.isConnected || !panel.open) return shield(false);
    if(!panel.matches(":modal") || inPanel(event) || otherModal()) return;
    if(event.type==="keydown" && event.key==="Tab" && !event.ctrlKey && !event.metaKey && !event.altKey && !event.isComposing) {
      if(recoverFocus(activeScope(),event.shiftKey)) event.preventDefault();
      return event.stopPropagation();
    }
    if(event.type==="beforeinput" || (event.type==="keydown" && isUndo(event))) event.preventDefault();
    event.stopPropagation();
  };
  function shield(on) {
    if(on===!!guard) return;
    if(on) {
      guard=new AbortController();
      for(const event of isolated) window.addEventListener(event,contain,{capture:true,signal:guard.signal});
    } else {
      watchUnder.disconnect();
      under.clear();
      guard.abort();
      guard=null;
    }
  }
  panel.addEventListener("close",event=>{ if(event.target===panel && (!panel.open || !panel.isConnected)) shield(false); });
  // Safari lets waiting work run between this event and the change it announces, and forgets the
  // change when that work touches the field. So what others write waits until the key is through.
  // It has to be the first listener that hears of it: the work begins when one is done.
  window.addEventListener("beforeinput",event=>{ const go=panel.contains(event.target) && session?.hold(); if(go) setTimeout(go); },true);
  // Undo reaches the last field that was written in, also when it is covered: that would take away what
  // somebody else typed there. In a field that is in use it goes on working.
  const coveredFor=({target})=>(!!masked || !!shrouded) && target instanceof Element && panel.contains(target) && (!target.matches("input,textarea") || !!target.closest("[hidden],[inert]"));
  window.addEventListener("beforeinput",event=>{ if(event.inputType?.startsWith("history") && coveredFor(event)) event.preventDefault(); },true);
  window.addEventListener("keydown",event=>{ if(isUndo(event) && coveredFor(event)) event.preventDefault(); },true);
  const signin=el("a",tr("Sign in","تسجيل الدخول"));
  // In a tab of its own: this one may hold a document that is not saved.
  Object.assign(signin,{href:"/v1/live/login",target:"_blank",rel:"noopener"});
  // `handing` while the work of an open document goes to what is kept for its writer. `unwritten` is set
  // when the document did not take a change.
  let session, shown, last, kept=true, marked=[], waiting, card, veil=null, handing=false, unwritten=false;

  /** Takes back the question about a draft, and hides a suggestion that was shown only for it. Its text
      stays as it is. */
  function withdraw() {
    if(!prompt) return;
    const {button}=prompt;
    prompt=null;
    change.hidden=veiled();
    if(button.isConnected) message.replaceChildren();
  }
  function lapse(closed=false) {
    if(closed) turn.visit.ended=true;
    turn={visit:closed?visiting():turn.visit};
    withdraw();
  }
  const say=(words,...more)=>{
    withdraw();
    message.replaceChildren(...words?[words]:[],...more.flatMap(part=>[" ",part]));
  };
  const wrong=code=>tr(...WRONG[code]??["That did not work. Try again.","تعذّر إكمال الطلب. أعد المحاولة."]);
  /** The refusal in the line above, with the account that it was about. An owner can only invite one that they
      can name. `met` is the last lookup of who is here, and after how many `looks` it began. */
  let named=null, met=null;
  const sameOne=(a,b)=>!!a?.subject && a.subject===b?.subject && !!a.sitting && a.sitting===b.sitting;
  /** Names that account, as long as it is the one that is here. `basis` says whose refusal it was: who was here when
      this was tried. An answer from after the refusal cannot say that, so without a basis nobody is named. The newest
      answer says who is here now: asked for again when the window gets the focus or the panel is opened again.
      Somebody else gets neither the name nor the refusal, in whatever order the answers arrive. Two accounts can have
      one subject, so the sign-in has to be the same as well, and an older server has no names for them. If somebody
      may have come since (`moved`, or any time but the first), the words go until it is known that they have not. */
  async function identify(one=named) {
    const still=()=>named===one && message.firstChild===one.line;
    if(!one || !still()) return;
    const asked=++one.asked;
    if(asked>1) one.line.data="";
    // A way to sign in stays: it may be what was clicked.
    if(!one.out) one.part.replaceChildren();
    const now=await signedAs(), basis=await one.basis;
    if(basis?.subject!==undefined) one.first=basis;
    if(asked===one.asked) Object.assign(one,{now,heard:asked});
    // Something else may be said by then, and that account may have signed out.
    if(!still() || one.heard!==one.asked) return;
    const known=!!one.first?.subject;
    one.out=one.now.subject===null;
    if(one.out) {
      // Somebody who had an account then was refused for it, which says nothing about now.
      if(!one.line.data) one.line.data=one.first?.subject===null?one.words:wrong("401");
      signin.hidden=false;
      one.part.replaceChildren(" ",signin);
    } else if(sameOne(one.now,one.first)) {
      one.line.data=one.words;
      one.part.replaceChildren(" ",tr("Your account ID: ","معرّف حسابك: "),el("code",one.now.subject));
    } else if(one.now.subject===undefined && known) {
      // Nobody can tell who is here. The next time may.
    } else if(one.line.data && (!known || !one.now.sitting && one.now.subject===one.first.subject)) {
      // This cannot be proven, and nobody has come or gone. So the words stay, and nobody is named.
      one.part.replaceChildren();
    } else {
      // Somebody else may be here now, or nobody knows who was refused. The document has nothing to do with that.
      say();
    }
  }
  /** Nobody is named while the panel is closed, and what was refused is not there for whoever opens it next. */
  function unname() {
    if(!named) return;
    named.asked++;
    named.line.data="";
    if(!named.out) named.part.replaceChildren();
  }
  /** `basis` tells who is here when this is tried, if that is known. A refusal is about them. What may ask only
      later, as when a sign-out has to end first, gets `tried` and puts its answer there as `who`. */
  const run=(fn,basis)=>async()=>{
    const look=looks, {visit}=turn, tried={who:basis?.(look)};
    try { say(); await fn(tried); }
    catch(error) {
      if(silent(error)) return;
      const code=codeOf(error);
      if(code!=="403") return say(wrong(code),...code==="401"?[signin]:[]);
      const {who}=tried, moved=look!==looks || visit.over, words=wrong(code), line=document.createTextNode(moved?"":words);
      // Nobody knows whom this was about, and somebody else may be here. The document has not changed either.
      if(moved && !who) return say();
      say(line);
      named={line,words,part:el("span"),asked:0,basis:who,moved};
      message.append(named.part);
      // Otherwise it is asked when the panel is opened again.
      if(panel.open) void identify();
    }
  };
  // The same for what stands in a window over the panel, where the line above is covered.
  const runTool=fn=>async()=>{
    try { await fn(); }
    catch(error) { if(!silent(error)) toast(panel,tr(...error.message==="404"?["This is not available for this document.","هذا غير متاح لهذا المستند."]:
      WRONG[error.message]??["That did not work. Try again.","تعذّر إكمال الطلب. أعد المحاولة."])); }
  };
  const ctx={
    get session(){ return session; },
    get shown(){ return shown; },
    view:()=>last=session.view??last,
    node:id=>ctx.view()?.get(id),
    edits:()=>edits(session.role) && !!session.model && !session.frozen,
    get frozen(){ return !!session?.frozen; },
    look(anchor) {
      // Also if it is selected again later: the question was about what was there when it was asked.
      if(JSON.stringify(anchor)!==JSON.stringify(session.at)) lapse();
      session.look(anchor);
      shown?.looked?.();
      about();
      cells.draw();
    },
    write(change) {
      try { return session.edit(change); }
      catch(error){ unwritten=true; say(tr(...WRONG[error.message]??WRONG.invalid)); return false; }
    },
    /** Who else is where. */
    marks() {
      for(const [box,name] of marked){ box.classList.remove("live-here",name); delete box.dataset.who; }
      marked=[];
      for(const {session:id,actor,anchor} of session.people()) for(const box of shown?.boxes(anchor.target,anchor.start)??[]) {
        box.classList.add("live-here",color(id));
        box.dataset.who=actor.slice(0,6);
        marked.push([box,color(id)]);
      }
      cells.draw();
    },
  };
  // ---- Tools ----
  const cells=conflicts({panel,ctx,run:runTool});
  const badge=el("span",null,"badge-red");
  const calls=inbox({panel,ctx,run:runTool,changed(count) {
    badge.textContent=count;
    badge.hidden=!count;
    const name=tr("Unread mentions","إشارات غير مقروءة");
    mentionTool.title=name;
    mentionTool.setAttribute("aria-label",count?name+" ("+count+")":name);
  },go({thread,comment}) {
    const entry=entries.get(thread);
    selectTab(tabs.firstChild);
    if(!entry) return;
    if(!entry.item.detached) shown?.show(entry.item.anchor);
    // The words themselves: in a long discussion the reply that is meant can be far from its start.
    const node=entry.lines.get(comment)??entry.node;
    node.tabIndex=-1;
    node.focus({preventScroll:true});
    node.classList.add("live-called");
    node.addEventListener("blur",()=>node.classList.remove("live-called"),{once:true});
    node.scrollIntoView({block:"nearest"});
  }});
  const editing=()=>ctx.edits(), panelTools={panel,ctx,run:runTool,edits:editing};
  let company=null, past=null;
  const historyTool=picture("btn-ghost",tr("Version history","سجل الإصدارات"),ICONS.history,()=>{ past=openHistory(panelTools); });
  const mentionTool=picture("btn-ghost",tr("Unread mentions","إشارات غير مقروءة"),ICONS.mention,()=>calls.open());
  const companyTool=picture("btn-ghost",tr("Organization","المؤسسة"),ICONS.audit,()=>openCompany({...panelTools,api,company}));
  const accessTool=press("btn-share",null,()=>openAccess(panelTools));
  accessTool.append(icon(ICONS.share),el("span",tr("Manage access","إدارة الوصول")));
  const signOutTool=picture("btn-ghost live-signout",tr("Sign out","تسجيل الخروج"),ICONS.signout,()=>locked() || signOut(),
    // What is typed in a field would count as entered when the field is left, before anybody was asked about it.
    ()=>!!shown?.pending());
  // `paused` is the document that waits for the end of a sign-out nobody could confirm.
  let signedIn=null, leaving=false, opening=0, paused=null, companyRow=null;
  /** While somebody signs out, or while what they leave behind is still being put away. */
  const locked=()=>leaving || handing;
  /** What the server said last about this browser. Only one of the two ways is offered. */
  function signed(now) {
    signedIn=now;
    signin.hidden=now;
    if(companyRow) companyRow.hidden=now;
    equip();
  }
  // Several may ask at once who is here. What was asked first says nothing any more once a later
  // question has its answer, in whatever order they arrive, also if the panel was opened again since.
  let question=0, settled=0;
  const latest=mine=>mine>=settled && !!(settled=mine);
  /** A request of an opening that tells who is here as well. Its refusal keeps its place among the questions. */
  async function numbered(fn) {
    const asked=++question;
    try { return await fn(); }
    catch(error) { throw Object.assign(error,{asked}); }
  }
  /** Which document was asked for last. Opening one takes several answers, and meanwhile the panel can be
      opened again and another one asked for. That is not the same as who was heard of last: see `numbered`.
      Each opening has its own, with the `id` once there is one. */
  let aim={}, waits=[], turns=0;
  const decided=()=>{ turns++; for(const go of waits.splice(0)) go(); };
  /** `trial` if it is to be created first: without an `id` nobody knows yet whether there will be one. */
  const aimAt=(id,trial=false)=>{
    aim={id,trial,who:here,era,ends,look:looks,visit:turn.visit,before:aim};
    decided();
    return aim;
  };
  /** Nothing came of it, so what was asked for before may still open. */
  const giveUp=goal=>{
    goal.dead=true;
    while(aim.dead) aim=aim.before;
    decided();
  };
  const superseded=()=>new Superseded();
  /** Resolves when this is the one that was asked for last. All that came after it may still come to nothing.
      If one of them is there, or the browser was signed out, it is not opened any more. */
  async function turnOf(goal) {
    while(goal!==aim) {
      let one=aim;
      while(one && one!==goal && (one.dead || one.trial && !one.id)) one=one.before;
      if(one!==goal) throw superseded();
      await new Promise(go=>waits.push(go));
    }
  }
  // The number of a document is only for the account that it was for. `here` is the one that was heard of
  // last, also while nobody is signed in. `era` is another one each time that somebody else came, for what
  // was opened before anybody knew who is here. `ends` counts the sign-outs: nothing from before comes back.
  let here, era=0, ends=0;
  /** Documents that were not opened here, and the one in the address whose opening failed. */
  const ways=[];
  let trail=null;
  const theirs=({who,era:then})=>who?sameAccount(who,here):then===era;
  const noAddress=()=>history.replaceState(null,"",location.pathname+location.search);
  /** Shows what is for whoever is here. The rest stays in this page for when they are back. */
  function scope() {
    arrange(others,ways.filter(theirs).map(({row})=>row));
    if(!trail || session) return;
    const path="#live/"+trail.id;
    if(!theirs(trail)) { if(location.hash===path) noAddress(); }
    else if(!location.hash) history.replaceState(null,"",path);
  }
  function seen(now) {
    if(!now) return;
    if(here && !sameAccount(now,here)) era++;
    here=now;
    scope();
  }
  /** Where no page for sharing asks who is here, this does, as long as there is something to hide or show. */
  async function survey() {
    if(leaving || !ways.length && !trail) return;
    const mine=++question, look=looks, answer=await api("/v1/live").catch(()=>null);
    // If the window got the focus meanwhile, it is asked again.
    if(answer && look===looks && !leaving && latest(mine)) seen(accountOf(answer));
  }
  /** A document that is not opened here any more. What is open by now stays, with all that is said about
      it, so this has a place and a link of its own. It is for the account that it was for, and ends with a
      sign-out. */
  function beside({id,made,who,era,ends:then}) {
    if(!id || then!==ends || id===aim.id || ways.some(way=>way.id===id)) return;
    const row=el("p",made?tr("The other document was shared as well.","تمت مشاركة المستند الآخر أيضًا."):tr("The other document was not opened here.","لم يُفتح المستند الآخر هنا.")), link=el("a",tr("Open it in a new tab","فتحه في علامة تبويب جديدة"));
    Object.assign(link,{href:location.pathname+"#live/"+id,target:"_blank",rel:"noopener"});
    row.append(" ",link);
    ways.push({id,who,era,row});
    scope();
  }
  /** Runs an opening. Whatever becomes of one that is not the last any more, it says nothing where the last
      one may have said something. */
  async function towards(goal,fn) {
    try { return await fn(); }
    catch(error) {
      if(goal===aim) throw error;
      beside(goal);
      throw superseded();
    }
  }
  /** What the page for sharing does when nobody is signed in any more: see `begin`. */
  let withdrawOffer=()=>{};
  /** What went wrong. With a 401 nobody is signed in, unless whoever asked later has heard otherwise. */
  function codeOf({message:code,asked}) {
    if(code!=="401") return code;
    if(asked!==undefined && !latest(asked)) return "turned";
    signed(false);
    withdrawOffer();
    return code;
  }
  /** While the panel is `locked`, nothing else may begin. The button itself keeps the focus. A document
      that is covered cannot be used either, nor the tools that show it. */
  function hush() {
    const shut=locked();
    content.inert=side.inert=shut || !!shrouded;
    heldBox.inert=others.inert=curtain.inert=shut;
    for(const tool of headTools.children) tool.inert=(shut || !!shrouded) && tool!==signOutTool;
    signOutTool.setAttribute("aria-disabled",String(shut));
  }
  mentionTool.append(badge);
  badge.hidden=true;
  function equip() {
    const has=!!session?.role && !session.frozen && session.history!==undefined;
    arrange(headTools,[...has?[...session.history?[historyTool]:[],...session.account?[mentionTool]:[],
      ...company?.admin?[companyTool]:[],...session.role==="owner"?[accessTool]:[]]:[],...signedIn?[signOutTool]:[]]);
    hush();
  }
  /** Whom one can name here. Asked for again after a while: people come and go. */
  let known={at:0};
  const reachable=()=>{
    if(Date.now()-known.at>30000 || known.room!==session) {
      const mine=known={at:Date.now(),room:session,list:session.ask("people").then(({people})=>people)};
      mine.list.catch(()=>{ mine.at=0; });
    }
    return known.list;
  };

  /** The words, the cell or the thing that an anchor is about. */
  function quote({target,start,end}) {
    const node=ctx.node(target);
    if(!node) return "";
    if(node.kind==="sheet") return node.attrs.name+"!"+cellName(...cellPlace(start));
    const text=[...node.text??""];
    return (start===end?text.slice(0,40):text.slice(start,end)).join("") || node.attrs.name || "";
  }
  const load=once(async()=>{ const module=await import(loro); await module.default({module_or_path:wasm}); return module; });

  // ---- People and state ----
  function freeze() {
    lapse();
    kept=false;
    takeOut();
    // Detach the reusable conflict card before disabling the outgoing view's buttons.
    cells.clear();
    shown?.freeze();
    side.replaceChildren();
    for(const part of [downloads,comments,admin,people,revoke,stopArea]) part.replaceChildren();
    chips.clear();
    calls.clear();
    for(const open of panel.querySelectorAll("dialog.juice")) open.close();
    equip();
  }
  function state(value,reason,branch) {
    status.textContent=tr(...STATUS[value]);
    status.dataset.state=value;
    launch.textContent=label()+" · "+status.textContent;
    if(!session.over) return describeRoom();
    freeze();
    card?.remove();
    if(branch) return recover(branch);
    // Until `ended` says what became of the edits.
    if(value==="revoked") return say();
    kept=true;
    vacate();
    say(tr(...WRONG[reason]??["Your last changes could not be merged.","تعذّر دمج تغييراتك الأخيرة."]));
  }
  /** The document is left and waits for somebody to open it again. What was said about it is over: a word
      that it is saved would be about the connection from before. */
  function closed() {
    status.textContent=tr("Closed","مغلق");
    delete status.dataset.state;
    launch.textContent=label()+" · "+status.textContent;
  }
  /** The button that throws work away, after a question. */
  function discarding(region,busy,fn) {
    const discard=action(tr("Discard","تجاهل"),()=>{
      if(busy()) return;
      const dialog=el("dialog",null,"recovery-confirm"), question=el("h3",tr("Discard these edits?","هل تريد تجاهل هذه التعديلات؟"));
      question.id="recovery-question";
      dialog.setAttribute("aria-labelledby",question.id);
      dialog.append(question,action(tr("Cancel","إلغاء"),()=>dialog.close()),action(discard.textContent,()=>{ dialog.close(); return fn(); }));
      dialog.onclose=()=>{ dialog.remove(); if(discard.isConnected) discard.focus(); };
      region.append(dialog);
      dialog.showModal();
    });
    return discard;
  }
  // ---- What only this page has ----
  const cards=new Map();
  /** The work of one writer that nothing is going to send by itself. */
  function stuck(hold) {
    const sending=hold===writer && session && (!session.over || session.branch);
    return [...sending?session.withheld:hold.pending.values(),...hold.refused.values(),...hold.drafts];
  }
  function drop(hold,items) {
    for(const map of [hold.pending,hold.refused]) for(const [id,value] of map) if(items.includes(value)) map.delete(id);
    hold.drafts=hold.drafts.filter(draft=>!items.includes(draft));
    if(hold===writer) void session?.forget(items);
    shelve();
  }
  /** One card for each writer, until their work is sent, saved or discarded. It says how much there
      is and never what it says: somebody else may be looking by now. */
  function shelve() {
    // One that became part of another.
    for(const [hold,{region}] of cards) if(!holds().includes(hold)){ region.remove(); cards.delete(hold); }
    for(const hold of holds()) {
      const count=stuck(hold).length, shelf=cards.get(hold);
      if(!count) {
        shelf?.region.remove();
        cards.delete(hold);
        continue;
      }
      const {region,desc,sendNow}=shelf??cards.set(hold,heldCard(hold)).get(hold);
      const asks=hold===writer && !!session && !session.over && session.sendable().length>0;
      sendNow.hidden=!asks;
      reword(desc,asks?tr("Waiting to be sent: "+count+". It could not be confirmed whose name these comments would be sent in. Check that the account that wrote them is signed in, then send them or save a copy. Sending again does not repeat a comment.",
        "في انتظار الإرسال: "+count+". تعذّر تأكيد الاسم الذي ستُرسل به هذه التعليقات. تأكد من تسجيل الدخول بالحساب الذي كتبها، ثم أرسلها أو احفظ نسخة. إعادة الإرسال لا تكرّر التعليق."):tr("Comments, suggestions or edits that were not sent: "+count+". Only this tab has them. Open the document again with the same account to go on, or save a copy.",
        "تعليقات أو اقتراحات أو تعديلات لم تُرسل: "+count+". لا توجد إلا في علامة التبويب هذه. افتح المستند من جديد بالحساب نفسه للمتابعة، أو احفظ نسخة."));
      if(!region.isConnected) heldBox.append(region);
    }
  }
  function heldCard(hold) {
    const region=el("section",null,"recovery-prompt"), name=tr("Unsent work in this tab","عمل لم يُرسل في علامة التبويب هذه");
    const desc=el("p",null,"recovery-desc"), actions=el("div",null,"recovery-actions"), buttons=el("div",null,"recovery-btns"), result=el("output");
    region.setAttribute("role","region");
    region.setAttribute("aria-label",name);
    result.setAttribute("role","status");
    let busy=false;
    /** Throws if another session or account is here than now, or if the panel was closed since. An
        answer that comes later is about somebody who may have left. */
    const staying=()=>{
      const room=session, page=writer, link=room?.link, over=room?.over, mine=hold===page && !hold.bound, {visit}=turn;
      return ()=>{ if(visit.over || room!==session || page!==writer || over!==room?.over || mine && link!==room?.link) throw Error("409"); };
    };
    const attempt=fn=>async()=>{
      if(busy) return;
      busy=true;
      result.textContent="";
      delete result.dataset.state;
      try { await fn(); }
      catch(error) {
        result.dataset.state="error";
        result.textContent=error.name==="AbortError"?tr("Nothing was saved.","لم يُحفظ شيء."):wrong(error.message);
      }
      finally { busy=false; }
    };
    /** Only its writer decides that it is not needed. Without proof, that is for what was written on
        this very connection, as with sending. */
    const discard=async items=>{
      const same=staying(), here=hold===writer && session && !session.over && !session.known?session.sendable():[];
      const chosen=here.length?items.filter(item=>here.includes(item)):items;
      await owned(hold,!here.length);
      same();
      drop(hold,chosen);
    };
    let confirmCopy;
    const save=action(tr("Save a separate copy","حفظ نسخة مستقلة"),attempt(async()=>{
      const same=staying(), items=stuck(hold), prove=async()=>{ same(); const info=await owned(hold); same(); return info; };
      const info=await prove();
      const text=new TextEncoder().encode(JSON.stringify({app:info.app,pending:items.map(intended)}));
      const suggestedName="unsent-"+info.app+".json";
      const fileHandle=await window.showSaveFilePicker?.({suggestedName});
      // The window for it may have been open for long.
      // Reading it back takes a while as well. The work stays if nobody can say any more whose it is.
      if(await deliver(fileHandle,suggestedName,text,prove)) { await prove(); return drop(hold,items); }
      result.dataset.state="warning";
      result.textContent=tr("Download offered","التنزيل متاح");
      confirmCopy?.remove();
      confirmCopy=action(tr("I have the copy","لديّ النسخة"),attempt(()=>discard(items)));
      buttons.append(confirmCopy);
      confirmCopy.focus();
    }));
    save.className="btn btn-primary";
    const sendNow=action(tr("Send now","إرسال الآن"),attempt(async()=>{
      const room=session, {visit}=turn;
      if(hold!==writer || !room || room.over) throw Error("409");
      // It is about what waits now. The answer to the question below may come much later.
      const word=room.offer(), {role}=await owned(hold,false);
      if(hold!==writer || room!==session || visit.over) throw Error("409");
      if(role==="viewer") throw Error("403");
      await room.release(word);
      shelve();
    }));
    buttons.append(discarding(region,()=>busy,attempt(()=>discard(stuck(hold)))),save,sendNow);
    actions.append(buttons);
    region.append(el("h3",name,"recovery-title-group"),desc,actions,result);
    return {region,desc,sendNow};
  }
  function recover(branch) {
    const owner=session, work=workOf(owner), {branchId,entries,reason}=branch;
    /** Nothing of it is shown, saved or deleted for anybody but its writer, each time anew. Its words
        are there from one proof until the next that fails, or until the panel closes. `turn` is
        another one after each of these: an answer to what was asked before it comes too late. What
        somebody began ends with the panel: `visit` is the one that it was begun in. */
    let round=0, blind=false, covering=false, from=null, stand=null;
    const here=()=>session===owner && owner.branch===branch;
    const prove=async({visit}=turn)=>{
      const asked=round, same=()=>{ if(!here() || asked!==round || visit.over) throw Error("409"); };
      same();
      await owned(work);
      same();
      if(branch.preview) preview.textContent=branch.preview;
      unmask();
      uncover();
    };
    /** Takes it from the screen for as long as that is asked, and leaves the document as it is. A proof brings it
        back with the focus, and `hide` is for when there is none. */
    const conceals=()=>{
      if(!here() || covering) return;
      covering=true;
      preview.textContent=count;
      const at=document.activeElement, inside=content.contains(at) || side.contains(at);
      if(inside) {
        from=at;
        stand=save.isConnected?save:open;
      }
      drape();
      if(inside) stand.focus();
    };
    const uncover=()=>{
      if(!covering) return;
      covering=false;
      drape();
      if(from?.isConnected && document.activeElement===stand) from.focus();
      from=stand=null;
    };
    const count=tr("Unsent changes: ","تغييرات لم تُرسل: ")+entries.length;
    const hide=()=>{
      round++;
      if(!here()) return;
      blind=true;
      preview.textContent=count;
      // The document shows these edits as well. It opens again with the copy.
      if(shown) {
        shown=null;
        content.replaceChildren();
        bare();
      }
      from=null;
      uncover();
      const focused=document.activeElement===save;
      confirmCopy.remove();
      if(save.isConnected) save.replaceWith(open);
      if(focused) open.focus();
    };
    veil={hide,cover:conceals,get covering(){ return covering; },look:()=>prove().then(()=>{
      if(blind) advise();
      blind=false;
    },({message:code})=>{
      if(here() && code!=="409") report("error",wrong(code));
      // Something else is in its place by now.
      if(!here()) uncover();
    })};
    const region=card=el("section",null,"recovery-prompt");
    region.setAttribute("role","region");
    region.setAttribute("aria-labelledby","recovery-heading");
    const top=el("div",null,"recovery-top"), heading=el("h3",null,"recovery-title-group");
    heading.id="recovery-heading";
    const svg=(tag,attrs)=>{
      const node=document.createElementNS("http://www.w3.org/2000/svg",tag);
      for(const [key,value] of Object.entries(attrs)) node.setAttribute(key,value);
      return node;
    };
    const lock=svg("svg",{width:15,height:15,viewBox:"0 0 24 24",fill:"none",stroke:"currentColor","stroke-width":1.75,
      "stroke-linecap":"round","stroke-linejoin":"round","aria-hidden":true});
    lock.append(svg("rect",{x:5,y:11,width:14,height:10,rx:2}),svg("path",{d:"M8 11V7a4 4 0 0 1 8 0v4"}));
    heading.append(lock,el("span",tr("Unsent edits found","عُثر على تعديلات لم تُرسل")));
    top.append(heading);
    const aside=reason==="aside", desc=el("p",aside?tr("You set these edits aside. Save a copy or discard them.","نحّيت هذه التعديلات جانبًا. احفظ نسخة منها أو تجاهلها."):tr("Your edits conflict with the shared version. The original will stay unchanged.",
      "تتعارض تعديلاتك مع النسخة المشتركة. ستبقى النسخة الأصلية دون تغيير."),"recovery-desc");
    const diff=el("div",null,"recovery-diff"), preview=el("span"), marker=el("span","+","diff-marker");
    marker.setAttribute("aria-hidden","true");
    preview.dir="auto";
    preview.textContent=count;
    diff.append(marker,preview);
    const actions=el("div",null,"recovery-actions"), buttons=el("div",null,"recovery-btns");
    const meta=el("span",new Date(branch.createdAt).toLocaleString(document.documentElement.lang),"recovery-meta");
    const result=el("output");
    result.setAttribute("role","status");
    result.setAttribute("aria-live","polite");
    const report=(state,words)=>{ result.dataset.state=state; result.textContent=words; };
    const advise=()=>{
      if(aside && branch.unsealed) report("warning",tr("These edits are only in this tab. Save a separate copy before closing it.","هذه التعديلات موجودة في علامة التبويب هذه فقط. احفظ نسخة مستقلة قبل إغلاقها."));
      else if(branch.unsealed || reason==="journal") report("error",tr(...WRONG.journal));
      else if(branch.localOnly) report("warning",tr("Kept on this device only. Save a separate copy.","حُفظت على هذا الجهاز فقط. احفظ نسخة مستقلة."));
      else if(reason==="budget_exceeded") report("warning",tr(...WRONG.budget_exceeded));
      else report("warning",branch.due?tr("This copy is over 30 days old. Save it now.","مرّ أكثر من ٣٠ يومًا على هذه النسخة. احفظها الآن."):
        tr("Sign in with the same account on this device to reopen this copy.","سجّل الدخول بالحساب نفسه على هذا الجهاز لإعادة فتح هذه النسخة."));
    };
    advise();
    const offered=tr("Download offered","التنزيل متاح");
    let busy=null;
    // One that the panel has left behind, as with the window for a file, is in nobody's way.
    const working=()=>!!busy && !busy.visit.over;
    const attempt=fn=>async()=>{
      if(working() || owner.branch!==branch) return;
      const mine=busy={visit:turn.visit};
      try { await fn(mine); }
      catch(error) {
        // The next one who opens the panel has not asked for it.
        if(!mine.visit.over) report("error",error.name==="AbortError"?offered:["owner","unproven","identity","409"].includes(error.message)?wrong(error.message):
          tr("Could not verify the copy. Try again.","تعذّر التحقق من النسخة. أعد المحاولة."));
      }
      finally { if(busy===mine) busy=null; }
    };
    async function finish(saved,mine) {
      await prove(mine);
      await owner.clearBranch(branchId);
      kept=true;
      region.remove();
      shut.focus();
      if(saved) {
        status.dataset.state="saved";
        status.textContent=tr("Copy saved","تم حفظ النسخة");
      }
      owner.dispose();
      await join(owner.id).catch(error=>{ if(!(error instanceof Superseded)) again(owner.id,wrong(error.message)); });
    }
    const confirmCopy=action(tr("I have the copy","لديّ النسخة"),attempt(mine=>finish(true,mine)));
    const save=action(tr("Save a separate copy","حفظ نسخة مستقلة"),attempt(async mine=>{
      await prove(mine);
      const verified=await keep("json",{branch,prove:()=>prove(mine)});
      if(verified) return finish(true,mine);
      if(mine.visit.over) return;
      report("warning",offered);
      buttons.append(confirmCopy);
      confirmCopy.focus();
    }));
    const open=action(tr("Open recovery copy","فتح نسخة الاسترداد"),attempt(async mine=>{
      await prove(mine);
      owner.openBranch();
      open.replaceWith(save);
      save.focus();
    }));
    for(const button of [open,save]) button.className="btn btn-primary";
    const discard=discarding(region,working,attempt(mine=>finish(false,mine)));
    if(!shown) content.replaceChildren();
    buttons.append(discard,shown?save:open);
    actions.append(meta,buttons);
    region.append(top,desc,diff,actions,result);
    content.before(region);
    say();
    (shown?save:open).focus();
    prove().catch(()=>{});
  }
  function describeRoom() {
    if(!session.role || session.frozen) return;
    const role={owner:tr("Owner","المالك"),editor:tr("Editor","محرّر"),commenter:tr("Commenter","معلّق"),viewer:tr("Viewer","مشاهد")}[session.role];
    reword(details.firstChild,title.textContent);
    reword(access,role+" · "+status.textContent);
    reword(self,tr("You","أنت")+" · "+role);
    // Presence is session-based. Only count this tab once it has synced.
    const count=session.synced?session.others.size+1:0;
    presence.dataset.connected=String(count>0);
    reword(presence,count?tr(count+" active","النشطون "+count):status.textContent);
  }
  const chips=new Map();
  function present() {
    if(session.frozen) return;
    describeRoom();
    const here=session.people();
    for(const id of chips.keys()) if(!here.some(({session})=>session===id)) chips.delete(id);
    arrange(people,here.map(({session:id,actor,anchor})=>{
      // The same one while they move about, or a click on it would be lost.
      if(!chips.has(id)){ const chip=action(actor,()=>shown?.show(chips.get(id).anchor)), at=el("span"); chip.className="live-person "+color(id); chip.append(at); chips.set(id,{chip,at}); }
      const entry=chips.get(id), {chip,at}=entry, words=quote(anchor);
      entry.anchor=anchor;
      chip.title=actor+(words?" · "+words:"");
      reword(at,words.slice(0,24));
      at.hidden=!words;
      return chip;
    }));
    ctx.marks();
  }

  // ---- Comments and suggestions ----
  const entries=new Map();
  const place=el("p",null,"live-about"), fresh=input(tr("Comment on the selection","علّق على التحديد")), change=el("textarea"), suggest=el("input"), choice=el("label");
  change.setAttribute("aria-label",tr("Suggested text","النص المقترح"));
  change.dir="auto";
  change.hidden=true;
  suggest.type="checkbox";
  choice.append(suggest,tr("Suggest other words","اقتراح كلمات أخرى"));
  // `offeredWords` is what a suggestion began with. `spot` is the text that it is about, and what
  // the whole of it was: it stays when the selection goes, and the words may have moved since.
  // `covered` is the last time that somebody wanted to see a suggestion again which was hidden, while
  // it is not known who that is. `sight` is when it was shown last.
  let offeredWords="", spot=null, covered=null, sight={}, choiceless=false;
  const suggesting=()=>change.value!==offeredWords && (suggest.checked || !!change.value);
  const veiled=()=>!!masked || (prompt?.field===change?!!prompt.unsure:!!covered || !suggest.checked);
  // `masked` while the fields are hidden with what is in them, because a check failed when it was on
  // the screen. `doubted` from a failed check until one that succeeds: what comes back is hidden too.
  // `shrouded` while the whole document is covered: what was typed there and not entered or not sent is
  // also in its cells, in quotes of them and in every copy of it.
  // `left` is where somebody was when it was covered, and `late` is set if the window got the focus while the
  // panel was `locked`.
  let masked=null, shrouded=null, doubted=false, left=null, late=false;
  const curtain=el("div",null,"live-curtain");
  curtain.hidden=true;
  curtain.append(el("p",tr("What was being written here is hidden, because nobody could confirm that its writer is still signed in.","أُخفي ما كان يُكتب هنا لأنه تعذّر التأكد من أن كاتبه لا يزال مسجّل الدخول.")),
    action(tr("Show what was being written","إظهار ما كان يُكتب"),()=>{ if(session?.status!=="revoked") say(); void lift(); }));
  const typed=()=>!!fresh.value.trim() || suggest.checked && !covered && suggesting() || replies.size>0 || [...entries.values()].some(entry=>answerOf(entry).value.trim());
  /** Whether the document of a room, and so every copy of it, has edits that the room has not confirmed. `outdated` if
      they were deleted with the right to edit, and the page still shows the document that has them. */
  const unconfirmed=room=>room.over?room.unsent:room.unsaved>0 || room.outdated || room.outbox.some(({op})=>op);
  /** Whether the document shows something that only this page or this device has. */
  const unsentHere=()=>!!shown && !!session && (!!shown.pending() || !!shown.spent || unconfirmed(session));
  function drape() {
    const on=!!masked, all=!!shrouded;
    // First it cannot be used. A field that only loses the focus would enter what is in it.
    hush();
    content.hidden=side.hidden=all || !!veil?.covering;
    if(all) top.append(curtain);
    else if(curtain.parentNode===top) { if(add.parentNode===comments) add.after(curtain); else curtain.remove(); }
    for(const part of [freshBox,add]) part.hidden=on;
    for(const {reply,answer} of entries.values()) reply.hidden=answer.hidden=on;
    choice.hidden=on || choiceless;
    change.hidden=veiled();
    curtain.hidden=!on && !all;
  }
  /** Takes what is being written from the screen. It stays in its fields, and counts as before. */
  function mask() {
    const all=!shrouded && unsentHere(), words=!masked && typed();
    if(!all && !words) return;
    const at=document.activeElement, inside=panel.open && (comments.contains(at) || all && (content.contains(at) || side.contains(at)));
    if(words) masked={};
    if(all) {
      shrouded={};
      // Versions, and who may do what, are about the same document.
      for(const box of panel.querySelectorAll("dialog.juice")) box.close();
    }
    drape();
    if(!inside) return;
    if(!curtain.contains(at)) left=at;
    curtain.lastChild.focus();
  }
  /** Somebody else may be looking. What only its writer may see is covered, and so is what comes back before
      there is a proof. True if something is on its way. */
  function screen() {
    const waits=!!session && !session.over && !!(session.unsaved || session.outbox.length || session.withheld.length);
    if(waits) doubted=true;
    mask();
    return waits;
  }
  /** Only after a proof that its writer is here. */
  function unmask() {
    doubted=false;
    if(!masked && !shrouded) return;
    masked=shrouded=null;
    drape();
  }
  /** The document itself is gone from the page, so there is nothing to cover. */
  function bare() {
    if(!shrouded) return;
    shrouded=null;
    drape();
  }
  /** Shows it again if its writer is here. `quiet` if nobody asked for it. `asked` is the answer that it goes
      by, if that is on its way already. Without a word, a connection that has changed meanwhile is asked about again. */
  async function lift(quiet=false,asked,tries=2) {
    if(locked()) return;
    const mine=masked, all=shrouded, room=session, page=writer, link=room?.link, {visit}=turn;
    if(!mine && !all && !asked || !room) return;
    let why=await (asked??doubt(room));
    // Another check may have shown it already.
    if(room!==session || visit.over || mine && !masked || all && !shrouded) return;
    if(!why && (masked!==mine || shrouded!==all || page!==writer || link!==room.link || locked())) why="409";
    if(!why) {
      const inside=curtain.contains(document.activeElement);
      const back=left?.isConnected && !left.disabled?left:null;
      unmask();
      left=null;
      if(inside || !quiet) (all && shown?.pending() || (back?.getClientRects().length?back:fresh)).focus();
    } else if(quiet) {
      if(why==="409" && tries && !locked()) return lift(true,doubt(room),tries-1);
    } else if(!locked()) {
      // The way back to a document that has ended stays.
      if(room.status==="revoked") again(room.id,wrong(why)); else say(wrong(why),...foreign(why) && !room.over?[behind(room)]:[]);
    }
  }
  function forget() {
    covered=null;
    change.value=offeredWords="";
    suggest.checked=false;
    change.hidden=true;
    spot=null;
  }
  // The same words typed again are another draft.
  comments.addEventListener("input",({target})=>{ if(target===prompt?.field) prompt.edited=true; });
  suggest.onchange=()=>{
    withdraw();
    covered=null;
    if(suggest.checked) {
      if(!suggesting()) change.value=offeredWords=quote(session.at);
      // Its words were written by somebody who may have left since they were on the screen.
      else if(change.value && !(sight.room===session && sight.writer===writer && sight.visit===turn.visit && sight.looks===looks && sight.failures===failures)) return void reveal();
      sight={room:session,writer,visit:turn.visit,looks,failures};
    }
    change.hidden=veiled();
  };
  /** Shows a suggestion again that was hidden, if its writer is here. Until that is known nothing of it
      is on the screen, and it is not sent. */
  async function reveal() {
    const mine=covered={}, room=session, page=writer, {link}=room, {visit}=turn;
    change.hidden=veiled();
    let why=await doubt(room);
    if(covered!==mine) return;
    covered=null;
    if(!why && (room!==session || room.over || page!==writer || link!==room.link || visit.over || locked())) why="409";
    if(why) suggest.checked=false; else sight={room,writer,visit,looks,failures};
    change.hidden=veiled();
    if(why && room===session && !room.over && !visit.over && !locked()) say(wrong(why),...foreign(why)?[behind(room)]:[]);
  }
  const send=run(async()=>{
    const raw=fresh.value, text=raw.trim(), suggestion=suggest.checked?change.value:undefined;
    if(!text) return fresh.focus();
    // It is not known yet whether whoever is here wrote it.
    if(masked || covered) throw Error("409");
    const at=suggestion===undefined?session.at:spot?.at;
    // Never without the suggestion, and never about other words than those that were meant.
    if(suggestion!==undefined && (!at || ctx.node(at.target)?.text!==spot.words)) throw Error("place");
    if(!at) return fresh.focus();
    await session.note({kind:"comment",anchor:at,text,...suggestion!==undefined && {suggestion}});
    if(fresh.value===raw) fresh.value="";
    if(suggestion!==undefined && change.value===suggestion){ forget(); about(); }
  });
  const add=action(tr("Comment","تعليق"),send);
  fresh.onkeydown=event=>{ if(event.key==="Enter" && !event.isComposing) send(); };
  const freshBox=mentionable(fresh,reachable);
  function about() {
    const at=session.at, node=at && ctx.node(at.target);
    // Other words need words that they can stand in for. A suggestion that somebody wrote keeps
    // those that it was written for, until others are selected.
    const words=!!node && at.end>at.start, written=suggesting();
    if(words) spot={at:{target:at.target,start:at.start,end:at.end},words:node.text};
    else if(!written) forget();
    if(words && suggest.checked && !written) change.value=offeredWords=quote(at);
    const meant=written && !words?spot?.at:node && at;
    place.textContent=meant?tr("About: ","حول: ")+quote(meant):tr("Select something to comment on it.","حدّد شيئًا للتعليق عليه.");
    choiceless=!words && !written;
    choice.hidden=!!masked || choiceless;
    if(prompt && (prompt.link!==session.link || prompt.about!==place.textContent)) withdraw();
    change.hidden=veiled();
  }
  // ---- What is being written ----
  // `writer` is who the fields belong to. Replies wait in `replies` until their thread is shown.
  let writer=null, replies=new Map();
  const answerOf=({reply})=>reply.querySelector("input,textarea");
  /** Out of the fields, into the memory that belongs to this writer alone. */
  function stash() {
    const texts=new Map(replies);
    for(const [id,entry] of entries) if(answerOf(entry).value.trim()) texts.set(id,answerOf(entry).value);
    if(writer) {
      if(fresh.value.trim() || suggesting()) writer.drafts.push({kind:"comment",text:fresh.value,
        ...suggesting() && {suggestion:change.value,checked:suggest.checked,...spot && {anchor:spot.at,words:spot.words}}});
      for(const [id,text] of texts) writer.drafts.push({kind:"reply",thread:id,text});
    }
    entries.clear();
    replies=new Map();
    fresh.value="";
    forget();
    place.textContent="";
    // What is in the document stays covered.
    if(!shrouded) doubted=false;
    if(!masked) return;
    masked=null;
    drape();
  }
  /** Back into the fields. What finds no free field stays where it is. */
  function unstash() {
    writer.drafts=writer.drafts.filter(draft=>!putBack(draft));
  }
  function putBack({kind,text="",thread:id,suggestion,checked=true,anchor,words}) {
    if(kind==="reply") {
      const entry=entries.get(id);
      if(entry?answerOf(entry).value.trim():replies.has(id)) return false;
      if(entry) answerOf(entry).value=text; else replies.set(id,text);
      return true;
    }
    if(kind!=="comment" || fresh.value.trim() || suggestion!==undefined && suggesting()) return false;
    fresh.value=text;
    if(suggestion!==undefined) {
      change.value=suggestion;
      offeredWords=null;
      // Somebody may have written it and then decided against it.
      suggest.checked=checked;
      // Without the words that it is about, they have to be selected again.
      spot=anchor && words!==undefined?{at:anchor,words}:null;
    }
    return true;
  }
  function handOver(next) {
    if(writer===next) return;
    lapse();
    stash();
    writer=next;
    if(writer) unstash();
  }
  /** The server did not take it, and will not take it again as it is. `hidden` if it is not shown to
      whoever is here. */
  function returned(notes,hidden=false) {
    // Somebody who only watches has no fields.
    const shut=hidden || session.role==="viewer";
    for(const item of notes) if((shut || !putBack(item.note)) && (item.note.text || item.note.suggestion!==undefined)) writer.refused.set(item.note.id,{note:item.note});
    if(doubted) mask();
    if(session.view && !session.over) about();
    shelve();
  }
  /** What one keeps while it is there: somebody may be writing the reply or pressing a button. */
  function thread(id) {
    const reply=input(tr("Write a reply","اكتب ردًا")), answer=run(async()=>{
      const raw=reply.value, text=raw.trim();
      if(!text) return;
      if(masked) throw Error("409");
      reply.value="";
      try { await session.note({kind:"reply",thread:id,text}); }
      catch(error) {
        reply.value||=raw;
        if(doubted) mask();
        throw error;
      }
    });
    reply.value=replies.get(id)??"";
    replies.delete(id);
    reply.onkeydown=event=>{ if(event.key==="Enter" && !event.isComposing) answer(); };
    const entry={node:el("article"),reply:mentionable(reply,reachable),jump:action("",()=>shown?.show(entry.item.anchor)),answer:action(tr("Reply","رد"),answer),
      accept:action(tr("Accept","قبول"),run(()=>session.accept(entry.item))),
      settle:action("",run(()=>session.note({kind:"resolve",thread:id,resolved:!entry.item.resolved}))),
      // Each reply stays the same element, so that whoever was led to one is still there.
      lines:new Map()};
    return entry;
  }
  const words=(text,before="")=>{ const line=el("p"); line.append(before,...said(text)); return line; };
  function tell({item,node,lines,reply,jump,answer,accept,settle}) {
    const {anchor,detached,suggestion,resolved}=item, may=session.role!=="viewer" && !session.over;
    node.classList.toggle("live-settled",resolved);
    reply.hidden=answer.hidden=!!masked;
    reword(jump,detached?tr("Its text is gone","حُذف نصّه"):quote(anchor).slice(0,60)||tr("Go there","الانتقال إليه"));
    jump.disabled=detached;
    for(const {id,text,actor} of [{...item,actor:""},...item.replies]) if(!lines.has(id)) lines.set(id,words(text,actor && actor.slice(0,6)+" · "));
    reword(settle,resolved?tr("Reopen","إعادة الفتح"):tr("Resolve","حلّ"));
    arrange(node,[el("strong",item.actor.slice(0,6)),jump,lines.get(item.id),
      ...suggestion===undefined?[]:[el("p",(suggestion?tr("Suggested: ","المقترح: ")+suggestion:tr("Suggested: delete it","المقترح: حذفه"))+(item.accepted?" · "+tr("accepted","قُبل"):""),"live-suggestion")],
      ...item.replies.map(({id})=>lines.get(id)),
      ...may?[reply,answer]:[],
      ...may && suggestion!==undefined && !resolved && !detached && !item.beside && ctx.edits()?[accept]:[],
      ...may && (ctx.edits() || item.actor===session.name)?[settle]:[]]);
  }
  const heading=el("h3",tr("Comments","التعليقات"));
  function discuss() {
    clearTimeout(waiting);
    if(session.frozen) return;
    const now=session.threads.map(item=>{
      const key=JSON.stringify([item,quote(item.anchor),session.role,!!session.model]);
      if(!entries.has(item.id)) entries.set(item.id,thread(item.id));
      const entry=entries.get(item.id);
      if(entry.key!==key) tell(Object.assign(entry,{key,item}));
      return entry.node;
    });
    arrange(comments,[heading,...session.role==="viewer"?[]:[place,freshBox,choice,change,add,...shrouded?[]:[curtain]],...now]);
  }

  // ---- Who may do what ----
  /** A copy as a file. True if it is known to be there. Whoever exports a recovery copy has shown that
      it is theirs, and gives the way to ask again (`prove`). Any other copy may have edits that the room
      has not confirmed, and those are for their writer only, in every format. So it is asked who is
      here before anything else, and again right before anything gets out. */
  async function keep(ext="json",{profile="preserve",branch,prove}={}) {
    const room=session, {role,id}=room, page=writer, {link}=room, {visit}=turn, work=workOf(room);
    const own=async()=>{
      const same=()=>{
        if(session!==room || room.frozen || room.role!==role || writer!==page || visit.over || !room.bound && link!==room.link) throw Error("409");
      };
      same();
      await owned(work);
      same();
    };
    if(!branch && room.frozen) throw Error("409");
    let guarded=!branch && unconfirmed(room);
    if(guarded) await own();
    // Only now: what was on its way may have arrived while that was asked.
    const {rev}=room, current=ctx.view(), native=nativeFormats[room.app]===ext;
    const suggestedName="shared-"+room.app+"."+ext;
    const frontier=()=>native && room.model?.stamp().frontier.join(",");
    const pinned=frontier();
    const check=()=>{
      if(session!==room || room.rev!==rev || room.role!==role || branch && visit.over || (branch?room.branch!==branch:room.frozen) ||
        (native && (room.over || pinned!==frontier()))) throw Error("409");
    };
    const fileHandle=await window.showSaveFilePicker?.({suggestedName});
    check();
    let text=native?await exportNative(current,ext,{profile,source:()=>request("/v1/live/"+id+"/source")}):
      current && exportFile(current,room.threads,ext,profile);
    check();
    if(branch) {
      // A pending comment or an update that could not be replayed is absent from the projection.
      const pending=branch.entries.filter(item=>item.note || !item.fresh || !current).map(intended);
      if(pending.length || !text) {
        const copy=text?JSON.parse(new TextDecoder().decode(text)):{app:room.app};
        text=new TextEncoder().encode(JSON.stringify({...copy,pending}));
      }
    }
    // What was written since the export began is in the text as well. What was confirmed meanwhile is
    // asked about all the same.
    guarded||=!branch && unconfirmed(room);
    return deliver(fileHandle,suggestedName,text,async()=>{
      if(branch) await prove(); else if(guarded) await own();
      check();
    });
  }
  /** What somebody did, as it can be read in a file. */
  const intended=item=>item.op?JSON.parse(new TextDecoder().decode(item.op.intent)):item.note??item;
  /** True if the file is known to be there, with just these bytes. `prove` asks right before anything
      gets out whether it still may, and throws if not. A file is there only once it is closed, and
      writing can take long, so it is asked again before that. */
  async function deliver(fileHandle,suggestedName,text,prove) {
    if(!fileHandle) {
      await prove();
      const link=el("a");
      Object.assign(link,{href:URL.createObjectURL(new Blob([text])),download:suggestedName});
      link.click();
      setTimeout(()=>URL.revokeObjectURL(link.href),60000);
      return false;
    }
    const file=await fileHandle.createWritable();
    try {
      await prove();
      await file.write(text);
      await prove();
      await file.close();
    } catch(error) {
      try { await file.abort?.(); } catch { /* It was never there. */ }
      throw error;
    }
    const saved=new Uint8Array(await (await fileHandle.getFile()).arrayBuffer());
    if(saved.length!==text.length || !saved.every((byte,i)=>text[i]===byte)) throw Error("changed");
    return true;
  }
  function manage() {
    const owner=session.role==="owner" && !session.frozen, invite=tabs.lastChild;
    if(!owner && invite.getAttribute("aria-selected")==="true") selectTab(tabs.firstChild,invitePane.contains(document.activeElement) || invite===document.activeElement);
    invite.hidden=!owner;
    if(!owner) {
      for(const area of [admin,revoke,stopArea]) area.replaceChildren();
      return;
    }
    if(admin.firstChild) return;
    const subject=input(tr("Account ID","معرّف الحساب")), role=el("select"), expiry=input(tr("Access ends","تنتهي الصلاحية"),"datetime-local");
    const password=input(tr("Passcode (optional)","رمز المرور (اختياري)"),"password"), url=input(tr("Link to send","الرابط للإرسال"),"url"), links=el("div");
    role.setAttribute("aria-label",tr("Access","الصلاحية"));
    for(const [key,en,ar] of [["viewer","View","عرض"],["commenter","Comment","تعليق"],["editor","Edit","تعديل"]]) role.append(new Option(tr(en,ar),key));
    url.readOnly=true;
    password.autocomplete="new-password";
    const week=new Date(Date.now()+7*864e5);
    expiry.value=new Date(week-week.getTimezoneOffset()*60000).toISOString().slice(0,16);
    const room=session;
    const ask=(leaf,body)=>api("/v1/live/"+room.id+"/"+leaf,body);
    const field=control=>{
      const row=el("label",control.getAttribute("aria-label"));
      row.append(control);
      return row;
    };
    const result=el("div",null,"live-link"), notice=el("p");
    notice.setAttribute("role","status");
    const copy=action(tr("Copy link","نسخ الرابط"),run(async()=>{
      try {
        await navigator.clipboard.writeText(url.value);
        notice.textContent=tr("Link copied","نُسخ الرابط");
      } catch {
        url.focus();
        url.select();
        notice.textContent=tr("Select and copy the link.","حدّد الرابط وانسخه.");
      }
    }));
    url.dir="ltr";
    const address=el("bdi");
    address.append(url);
    result.hidden=true;
    result.append(notice,address,copy);
    const grant=leaf=>run(async()=>{
      const expires=Date.parse(expiry.value);
      if(!(expires>Date.now())) return expiry.focus();
      if(leaf==="invite" && !subject.value.trim()) return subject.focus();
      const made=await ask(leaf,leaf==="link"?{expires,...password.value && {password:password.value}}:{expires,subject:subject.value.trim(),role:role.value});
      if(room!==session || room.frozen || room.role!=="owner") return;
      password.value="";
      result.hidden=false;
      notice.textContent=made.link?tr("View link created","أُنشئ رابط العرض"):tr("Invite created","أُنشئت الدعوة");
      url.value=made.url;
      url.focus();
      url.select();
      if(made.link) {
        const row=el("p",tr("View link until ","رابط عرض حتى ")+new Date(expires).toLocaleString(document.documentElement.lang));
        row.append(" ",action(tr("Revoke link","إلغاء الرابط"),run(async()=>{ await ask("revoke",{link:made.link}); row.remove(); if(url.value===made.url){url.value="";result.hidden=true;} })));
        links.append(row);
      }
    });
    const stop=action(tr("Save and stop sharing","حفظ وإيقاف المشاركة"),run(async()=>{
      if(session.status!=="saved") throw Error("409");
      const {rev}=session;
      const end=run(async()=>{ if(room!==session || room.status!=="saved" || room.rev!==rev) throw Error("409"); await ask("stop",{savedRev:rev}); });
      if(await keep()) await end();
      else say(tr("Check that the file is in your downloads.","تأكّد من وجود الملف في التنزيلات."),action(tr("I have the file. Stop sharing","لديّ الملف. أوقف المشاركة"),end));
    }));
    const account=input(tr("Account ID","معرّف الحساب"));
    revoke.append(field(account),action(tr("Revoke access","إلغاء الصلاحية"),run(async()=>{
      if(!account.value.trim()) return account.focus();
      await ask("revoke",{subject:account.value.trim()});
      account.value="";
      say(tr("Access revoked","أُلغيت الصلاحية"));
    })));
    const send=action(tr("Invite","دعوة"),grant("invite"));
    send.className="btn btn-primary";
    admin.append(el("h3",tr("Invite to live room","دعوة إلى الغرفة")),el("p",historyNotice(),"live-disclosure"),
      field(subject),field(role),field(expiry),send,
      el("h3",tr("View-only link","رابط للعرض فقط")),field(password),
      action(tr("Create view link","إنشاء رابط عرض"),grant("link")),result,links);
    stopArea.append(el("p",tr("A stopped document stays in the Trash for 30 days.","يبقى المستند الموقوف في المهملات ٣٠ يومًا.")),stop);
  }

  function exportChoices(room,made) {
    const app=room.app, native=nativeFormats[app], worker=JSON.parse(globalThis.maktabManifest.json).workers[app];
    const group=el("div",null,"live-formats"), risk=el("p",null,"live-risk");
    group.setAttribute("aria-label",tr("File format","صيغة الملف"));
    risk.id="live-risk";
    risk.setAttribute("aria-live","polite");
    let format, original=false;
    const descriptions={
      json:tr("Maktab document","مستند مكتب"),odt:tr("OpenDocument text","نص مفتوح"),md:tr("Markdown","ماركداون"),
      txt:tr("Plain text","نص عادي"),ods:tr("OpenDocument sheet","جدول مفتوح"),csv:tr("Comma-separated","قيم بفواصل"),
      tsv:tr("Tab-separated","قيم بعلامات جدولة"),odp:tr("OpenDocument slides","عرض مفتوح"),
      drawio:tr("Editable diagram","رسم قابل للتعديل"),svg:tr("Vector image","صورة متجهة"),xfdf:tr("PDF annotations","تعليقات PDF"),
    };
    function row(ext) {
      const item=el("button"), tag=el("bdi",ext.toUpperCase()), description=el("span",descriptions[ext]);
      tag.dir="ltr";
      item.type="button";
      item.value=ext;
      description.id="live-format-"+ext;
      item.setAttribute("role","radio");
      item.setAttribute("aria-label",tag.textContent);
      item.setAttribute("aria-describedby",description.id);
      item.append(tag,description,icon("M20 6 9 17 4 12"));
      group.append(item);
      return item;
    }
    const main=worker && row(native);
    for(const ext of [...formats[app],"json"]) row(ext);
    if(main && native==="pdf") main.hidden=true;
    const caption=el("span"), save=action("",run(()=>{
      const profile=format!==native?"preserve":original?"preserve-source":"clean-copy";
      return keep(format,{profile});
    }));
    save.className="btn btn-primary live-export";
    save.setAttribute("aria-describedby",risk.id);
    save.append(icon("M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4 M7 10l5 5 5-5 M12 15V3"),caption);
    const clean=action(tr("Save a copy without history","حفظ نسخة بدون سجلّ"),run(()=>keep(format,{profile:"clean-copy"})));
    clean.setAttribute("aria-describedby",risk.id);
    const select=choices(group,"radio",item=>{
      format=item.value;
      const name=format.toUpperCase();
      caption.textContent=tr("Export ","تصدير ")+name;
      clean.disabled=format==="pdf";
      risk.textContent=format==="json"?tr("The history-free copy omits comments.","تُحذف التعليقات من النسخة بدون سجلّ."):
        format===native && original?tr("The original may contain hidden content. Live comments are omitted.","قد يحتوي الأصل على محتوى مخفي. تُحذف التعليقات المباشرة."):
        app==="wathaeq"?tr("Annotations only. PDF pages are omitted.","التعليقات فقط، بدون صفحات PDF."):
        format==="csv" || format==="tsv"?tr("Formatting and comments are omitted.","لن يُحفظ التنسيق أو التعليقات."):
        tr("Rebuilt copies may lose formatting. Comments are omitted.","قد تفقد النسخ المعاد إنشاؤها التنسيق. تُحذف التعليقات.");
    });
    const first=()=>group.querySelector("button:not([hidden])");
    select(first());
    // The CSV, TSV and SVG writers accept just one sheet or page.
    const single=[...group.children].filter(item=>["csv","tsv","svg"].includes(item.value));
    if(single.length) {
      made.scopeFormats=()=>{
        const multiple=ctx.view().children.get("").length!==1;
        for(const item of single) {
          const focused=item===document.activeElement;
          item.hidden=multiple;
          if(multiple && item.value===format) select(first(),focused);
        }
      };
      made.scopeFormats();
    }
    downloads.replaceChildren(el("h4",tr("Export a copy","تصدير نسخة")),group,risk,save,clean);
    if(!main) return;
    // A PDF has no rebuilt representation. Only an editor with a confirmed
    // source can select it, even if the role changes during the request.
    const source=available=>{
      original=available;
      main.querySelector("span").textContent=available?tr("Original file","الملف الأصلي"):tr("Rebuilt copy","نسخة معاد إنشاؤها");
      const focused=main===document.activeElement;
      main.hidden=native==="pdf" && !available;
      if(format===native) select(main.hidden?first():main,focused);
    };
    made.sourceRole=()=>{
      if(!edits(room.role)) return source(false);
      api("/v1/live/"+room.id+"/room").then(info=>{
        if(room===session && !room.frozen && made===shown && edits(room.role)) source(info.sourceFormat===native);
      }).catch(()=>{});
    };
    source(false);
    made.sourceRole();
  }

  // ---- The session ----
  const heard={
    view() {
      if(takeOut()) shelve();
      shown=null;
      const made=view(ctx);
      shown=made;
      content.replaceChildren(made.root);
      made.role();
      cells.draw();
      if(session.over){ made.freeze(); downloads.replaceChildren(); return; }
      if(!side.contains(tabs)) {
        roomPane.append(details,downloads,stopArea,comments);
        side.replaceChildren(shareHead,tabs,...panes);
        selectTab(tabs.firstChild);
      }
      side.dataset.app=session.app;
      exportChoices(session,made);
      present();
      about();
      discuss();
    },
    patch(patch) {
      shown?.patch(patch);
      shown?.scopeFormats?.();
      clearTimeout(waiting);
      if(patch.threads) discuss(); else waiting=setTimeout(discuss,300);
      cells.soon();
    },
    freeze,
    status:({value,reason,branch})=>{
      state(value,reason,branch);
      shelve();
      if(value==="saved"){ if(!known.told){ known.told=true; calls.refresh(); } cells.soon(); }
    },
    people:present,
    role() {
      title.textContent={nosos:"Nosos",jadawel:"Jadawel",shara2e7:"Shara2e7",rosoom:"Rosoom",wathaeq:"Wathaeq"}[session.app];
      if(session.role==="viewer" && !session.waiting) stash(); else if(writer.drafts.length && session.known) { unstash(); if(doubted) mask(); }
      say(session.waiting?tr("100 people are editing. You can watch until a place opens.","يحرّر ١٠٠ شخص الآن. يمكنك المشاهدة حتى يتاح مكان."):"");
      if(shown){ shown.role(); shown.sourceRole?.(); discuss(); }
      describeRoom();
      manage();
      signed(!!session.account);
      shelve();
      cells.draw();
    },
    /** What became of the edits of somebody who was refused. Nothing to say if it was a revocation. */
    ended({why,kept:safe,lost,notes}) {
      kept=true;
      void vacate();
      // Whoever may still comment sends these with the next visit.
      for(const {note,actor,unsure} of notes) writer.pending.set(note.id,{note,actor,unsure});
      handOver(null);
      shelve();
      if(!why) {
        if(lost) say(tr("Your access ended. Changes that were not sent and are deleted now: "+lost+".","انتهت صلاحيتك. تغييرات لم تُرسل وحُذفت الآن: "+lost+"."));
        return;
      }
      signed(why!=="out");
      signin.hidden=false;
      status.textContent=tr("Closed","مغلق");
      launch.textContent=label()+" · "+status.textContent;
      if(why==="other" || why==="unproven" || why==="unknown" && !session.bound) conceal();
      const words=[tr(...{
        stale:["The connection belonged to an earlier sign-in.","كان الاتصال تابعًا لتسجيل دخول سابق."],
        reduced:["You can no longer edit this document. Edits that were not sent are deleted.","لم يعد بإمكانك تعديل هذا المستند. حُذفت التعديلات التي لم تُرسل."],
        out:["You are signed out.","سُجّل خروجك."],
        other:["Another account is signed in now.","سُجّل الدخول الآن بحساب آخر."],
        unproven:["It cannot be confirmed that the account that is signed in now opened this document. Nothing was sent or deleted.",
          "لا يمكن التأكد من أن الحساب المسجّل دخوله الآن هو الذي فتح هذا المستند. لم يُرسل شيء ولم يُحذف شيء."],
        unknown:["Your access could not be checked.","تعذّر التحقق من صلاحيتك."]}[why])];
      if(safe) words.push(tr("Your unsent edits are kept on this device, encrypted. Open the document again with the same account to restore them.",
        "تعديلاتك التي لم تُرسل محفوظة على هذا الجهاز ومشفّرة. افتح المستند من جديد بالحساب نفسه لاستعادتها."));
      again(session.id,...words);
    },
    refused({note,status,waited}) {
      returned([{note}],waited && !session.known);
      say(tr(...status===409?["The text changed meanwhile. Select it again.","تغيّر النص في هذه الأثناء. حدّده من جديد."]:["This comment was not accepted.","لم يُقبل هذا التعليق."]));
    },
    /** The room has it after all, and it was put away here as unsent. */
    written({id}) {
      for(const hold of holds()) if(hold.room===session.id){ hold.refused.delete(id); hold.pending.delete(id); }
      shelve();
    },
    withheld:()=>shelve(),
    bound({info}){ handOver(held(session.id,info,{page:writer})); shelve(); },
    mention:()=>void calls.refresh(),
    conflicts:()=>void cells.refresh(),
    policy() {
      equip();
      if(!session.history) past?.close();
    },
    unsent({count,notes=[]}) {
      returned(notes,!session.known);
      if(count) say(tr(count+" changes were not sent: you can no longer edit this document.","لم يُرسل "+count+" من التغييرات: لم يعد بإمكانك تعديل هذا المستند."));
    },
  };
  /** Another account is here now. What the one before had on the screen is not for it. */
  function conceal() {
    shown=last=company=null;
    known={at:0};
    title.textContent=label();
    content.replaceChildren();
    bare();
    era++;
    here=undefined;
    scope();
  }
  /** Whether what was kept belongs to the account that this answer of the room is about. A server
      that cannot tell accounts apart gives each editor a generation of their own. Of anybody else it
      has only a name, which two accounts may share. */
  async function proves(info,{room,actor,bound,generation,doubt}) {
    if(bound) return info.bound===bound;
    if(info.actor!==actor) return false;
    if(info.bound) return info.sole===true;
    return generation!==undefined && !doubt && await generationOf(room,actor).catch(()=>null)===generation;
  }
  /** Who is here, if the server says that they wrote this work and may still open the document. A copy
      needs proof, and so does deleting. So does sending where there can be one (`copy` is false).
      "identity" if nobody can tell now. Then the work stays as it is.
      Every card and button asks here. When one of them gets no proof, the words of all go from the
      screen, and an answer to what was asked before that proves nothing any more ("409"). Nor does
      one from before the window got the focus, a yes or a no: then it is asked again. If another
      check has failed as well by then, the one who asked has to begin anew. */
  let failures=0, looks=0;
  async function owned(work,copy=true) {
    for(let asked=failures;;) {
      const look=looks;
      let info, failed;
      try { info=await proof(work,copy); }
      catch(error) {
        failed=error;
        if(asked===failures) asked++;
        failures++;
        veil?.hide();
        withdraw();
        doubted=true;
        mask();
      }
      if(asked!==failures) throw look===looks && failed || Error("409");
      if(look!==looks) continue;
      if(failed) throw failed;
      return info;
    }
  }
  async function proof(work,copy) {
    const {room,bound,actor,generation}=work;
    const info=await roomInfo(room,bound??actor).catch(({message:code})=>{
      throw Error(code==="412" && !bound?"unproven":["401","403","404","412"].includes(code)?"owner":"identity");
    });
    if(!isOf(info,work)) throw Error(!bound===!info.bound?"owner":"unproven");
    if(copy?!await proves(info,work):!info.bound && generation!==undefined && !await proves(info,{...work,doubt:false})) throw Error("unproven");
    return info;
  }
  const workOf=({id,actor,bound,journal})=>({room:id,actor,bound,generation:journal.generation,doubt:journal.page?.doubt});
  // Somebody may have signed in elsewhere while this window was in the background or the panel closed.
  window.addEventListener("focus",()=>{
    // First of all, and also if nothing is on the screen yet: what is still being asked was about before.
    looks++;
    if(!panel.open) return;
    veil?.cover();
    // It is covered before anybody has answered, also if nobody was refused or asked about it.
    const waits=screen();
    if(prompt) {
      prompt.unsure=true;
      change.hidden=veiled();
    }
    void identify();
    void veil?.look();
    if(locked()) return void (late=true);
    // That look is the proof for all that a recovery copy shows.
    if(session?.branch) return void recheck();
    const covers=!!masked || !!shrouded || waits, asked=session && (covers || prompt)?doubt(session):undefined;
    void recheck(asked);
    void lift(true,covers?asked:undefined);
  });
  window.addEventListener("focus",()=>{ if(!panel.open || !content.querySelector(".live-begin")) void survey(); });
  /** Whoever opens the panel again may be somebody else. What is not sent is only shown to its writer,
      and that has to be proven then, also if nobody was refused before. */
  const cover=()=>{
    lapse(true);
    unname();
    veil?.hide();
    // What is on its way may come back.
    screen();
  };
  // It may be open again by then, and `open` has done this already.
  panel.addEventListener("close",()=>{ if(!panel.open) cover(); });
  window.addEventListener("focus",async()=>{
    const room=session;
    if(room?.status!=="revoked" || !room.subject) return;
    // Accounts of two providers can have the same subject. The room can tell them apart.
    const other=room.bound?await roomInfo(room.id,room.bound).then(()=>false,({message})=>message==="412"):
      await whoami().then(now=>now && (now!==room.subject || roomInfo(room.id).then(async info=>!(room.account?await proves(info,workOf(room)):isOf(info,room)),
        ({message})=>!!room.account && ["403","404"].includes(message))));
    if(room===session && other) conceal();
  });
  // Every tab with a room shares this lock, from before it asks for the room and for as long as it
  // may have something to lose. Whoever signs out needs it alone, until the server has answered.
  const ROOM="live-room";
  let occupied=null;
  function occupy() {
    if(occupied) return occupied.ready;
    // Longer than signing out can take, so that a tab that hangs shuts nobody out.
    const mine=occupied={}, signal=AbortSignal.timeout(75000);
    mine.ready=new Promise((ready,fail)=>{
      mine.done=(async()=>navigator.locks.request(ROOM,{mode:"shared",signal},()=>new Promise(free=>{ mine.free=free; ready(); })))().catch(()=>{
        // Without locks documents open as before: then no tab of this browser can sign out. If
        // there are locks and this one was refused, another tab could, and would not see this one.
        if(!navigator.locks) return ready();
        if(occupied===mine) occupied=null;
        fail(Error(signal.aborted?"leaving":"lock"));
      });
    });
    return mine.ready;
  }
  /** Resolves when the lock is free again. */
  async function vacate() {
    const mine=occupied;
    occupied=null;
    if(!mine) return;
    await mine.ready.catch(()=>{});
    mine.free?.();
    await mine.done;
  }
  /** Gives the lock up if nothing here needs it. */
  function rest(){ if(!opening && !handing && (!session || session.over && kept)) void vacate(); }
  /** Opening a document, with all that is asked before it. It waits for a sign-out in another tab,
      and a sign-out waits for it. */
  async function inside(fn) {
    opening++;
    let told=false;
    const slow=setTimeout(()=>{ told=true; say(tr("Another tab is signing out. Waiting for it…","تسجيل الخروج جارٍ في علامة تبويب أخرى. في الانتظار…")); },500);
    try {
      await occupy();
      clearTimeout(slow);
      if(told) say();
      return await fn();
    } finally {
      clearTimeout(slow);
      opening--;
      rest();
    }
  }
  const reach=(path,method,headers)=>fetch(path,{method,headers,credentials:"same-origin",cache:"no-store",redirect:"error",signal:AbortSignal.timeout(10000)});
  /** The account of this browser, null if there is none, and undefined if nobody can tell. */
  const whoami=async()=>(await signedAs()).subject;
  /** The same with all that the server says about it, and the name of this sign-in: see `sitting`. */
  async function signedAs() {
    try {
      const response=await reach("/v1/live","GET");
      return response.status===401?{subject:null}:response.ok?{...await response.json(),sitting:response.headers.get("live-session")??""}:{};
    } catch { return {}; }
  }
  /** The name of the session that this browser has here, null if there is none, and undefined if nobody
      can tell. Each sign-in has its own, also if two accounts have one subject. An older server has no
      names for them: then it is empty. */
  const sitting=async()=>{
    try {
      const response=await reach("/v1/live","GET");
      return response.status===401?null:response.ok?response.headers.get("live-session")??"":undefined;
    } catch { return undefined; }
  };
  /** `goal` is the opening that this is part of. If another one was begun since, it waits until that one is
      there, and ends without a trace, or until nothing came of it. Then it asks anew who is here, since that
      may be why, and goes on only for the account that it began with. The same if the other one has come and
      gone while an answer was on its way, or if the page has heard of somebody else since, or if somebody may
      have come: the window got the focus, or the panel was closed. */
  const join=(id,info,before,goal=aimAt(id))=>towards(goal,()=>inside(async()=>{
    let store, first;
    const refresh=(info,current)=>edits(info.role) || info.waiting?provision(id,info,current):projectionJournal(id,info,current);
    try {
      for(;;) {
        await turnOf(goal);
        // Only for what is said and shown when somebody else signs in later.
        before??=whoami();
        const began=[turns,era], look=looks, {visit}=turn, left=()=>look!==looks || visit!==turn.visit;
        const passed=()=>turns!==began[0] || era!==began[1] || left();
        try {
          info??=await numbered(()=>roomInfo(id,first?.bound));
          if(first && !isOf(info,first)) throw Error("412");
          first??=info;
          if(goal===aim) store=await numbered(()=>refresh(info,store)).catch(error=>{ throw ["401","403"].includes(error.message)?error:Error("journal"); });
          if(goal===aim && !passed()) break;
        } catch(error) {
          // The device is not to blame if the keys were refused because somebody else is here.
          // And a refusal from before that says nothing about who is here now.
          if(goal===aim && !(error.message==="journal"?passed():left())) throw first && error.message==="412"?Error("403"):error;
        }
        info=undefined;
        // Nobody has been let in yet, so it is for whoever is here now.
        if(!first) before=undefined;
      }
    } catch(error) {
      // What is on the device stays there for the next time.
      store?.close?.();
      throw error;
    }
    handOver(store.page);
    for(let i=ways.length;i--;) if(ways[i].id===id) ways.splice(i,1);
    trail=null;
    // That was a proof as well.
    unmask();
    shown=last=paused=null;
    known={at:0};
    company=null;
    const mine=session=new Session({id,journal:store,refresh,load,request,lapsed:()=>verdict(mine,before),emit:event=>{ if(mine===session) heard[event.kind](event); },
      open:(path,protocol)=>new WebSocket(location.origin.replace(/^http/,"ws")+path,protocol),later:(fn,ms)=>setTimeout(fn,ms)});
    // Only who belongs to an organization has one, and only its admins may read its log.
    api("/v1/live/organization").then(found=>{ if(mine!==session) return; company=found.handle?found:null; equip(); }).catch(()=>{});
    // The id alone opens nothing. It brings this tab back here after a reload.
    history.replaceState(null,"","#live/"+id);
    scope();
    void survey();
    content.replaceChildren(el("p",tr("Opening…","جارٍ الفتح…")));
    state("pending");
    await session.start(info);
  }));
  /** What a refusal meant. A connection may be older than the sign-in that this browser has now, and
      a server refuses people who are not signed in with the same number. So it is a revocation only
      if the answer of this moment names the account that it refuses, and it is the one of here. */
  async function verdict(mine,before) {
    const {generation}=mine.journal;
    mine.subject=await before;
    // Somebody without an account has nothing here that they could lose.
    if(!mine.account) return "";
    try {
      const info=await roomInfo(mine.id,mine.name);
      if(!isOf(info,mine)) return !mine.bound===!info.bound?"other":"unproven";
      // Where two accounts can have one name, this may be about the other. Then nothing is deleted.
      if(!info.bound) return await proves(info,workOf(mine))?"stale":"unproven";
      if(!generation) return "stale";
      if(!edits(info.role) && !info.waiting) return "reduced";
      // Another grant: the one that these edits were made under has ended.
      const current=await generationOf(mine.id,mine.actor,info.bound).catch(()=>null);
      return current===null?"unknown":current===generation?"stale":"";
    } catch(error) {
      const {message:code,actor}=error;
      if(code==="403" && actor && actor===mine.bound) return "";
      if(code==="401") return "out";
      if(code==="412" && mine.bound) return "other";
      // Nobody can tell whom this was about, so nothing is deleted. This is only for the words.
      const now=await whoami();
      return now===null?"out":now && mine.subject && now!==mine.subject?"other":code==="412"?"unproven":"unknown";
    }
  }
  /** The last way back that was offered. */
  let way=null;
  /** What is on the screen stays there to be read. The way back first asks who is signed in, and
      the words stay until it is open. */
  function again(id,...words) {
    let busy=false;
    way=action(tr("Open the document again","فتح المستند من جديد"),async()=>{
      if(busy || leaving) return;
      busy=true;
      const goal=aimAt(id);
      if(trail?.id===id) Object.assign(goal,{who:trail.who,era:trail.era});
      try {
        await towards(goal,()=>inside(async()=>{
          await numbered(async()=>{ if(await whoami()===null) throw Error("401"); });
          await join(id,undefined,undefined,goal);
        }));
      } catch(error) {
        if(goal!==aim) return;
        const code=codeOf(error);
        again(id,wrong(code));
        if(code==="403") void survey();
      }
      finally { busy=false; }
    });
    say(...words,signin,way);
  }
  /** What was typed for the discussion and not sent. The words that a suggestion starts with are not. */
  const drafts=()=>[fresh,...[...entries.values()].map(answerOf)].filter(field=>field.value.trim()).concat(suggesting()?[change]:[]);
  window.addEventListener("online",()=>{
    session?.wake();
    // Nobody could tell before who is here.
    if(panel.open && !session?.branch) void lift(true);
  });
  // Edits wait on this device and come back. What only this page has does not.
  window.addEventListener("beforeunload",event=>{ if(handing || !kept || session && !session.over && (session.unsaved || shown?.pending()) || holding() || drafts().length || replies.size){ event.preventDefault(); event.returnValue=true; } });

  // ---- Signing out ----
  /** Why signing out has to wait, or nothing. An edit that was not sent would be left behind. */
  function blocked() {
    if(opening) return "opening";
    if(!kept) return "copy";
    if(!session || session.over) return;
    // What nobody here can decide about stays in the tab, behind its count.
    if(session.known?writer?.refused.size || session.withheld.length:session.sendable().length) return "copy";
    if(shown?.pending()) return "entry";
    if(session.unsaved || session.outbox.length) return "unsent";
    if(drafts().some(field=>comments.contains(field))) return "draft";
  }
  /** The way on for somebody who cannot show that the work of the open document is theirs. */
  const behind=room=>action(tr("Leave them unsent and sign out","اتركها دون إرسال وسجّل الخروج"),run(async()=>{
    if(room!==session || locked()) return;
    // The one who asks is who is here now. All that follows takes a while, and somebody else may sign
    // in meanwhile who has not asked for it, and who is not the writer either.
    const asked=turn, {visit}=asked, work=workOf(room), name=await sitting(), whose=await doubt(room);
    // Whoever opens the panel again has not asked for it.
    if(room!==session || locked() || visit.over || !panel.open) return;
    if(whose && !foreign(whose)) return say(wrong(whose),behind(room));
    // Without that name nobody can be signed out afterwards. Then nothing is put away either.
    if(name===undefined || name==="") return say(wrong(name===""?"outdated":"unchecked"),behind(room));
    if(!whose) {
      const why=blocked();
      if(why) return refuse(why,asked);
    } else {
      // Until the device or this page has all of it, the tab is not closed without a word. Nor does
      // anybody sign out from here in another way, and the other tabs are not told that it is over.
      handing=true;
      hush();
      try {
        // Also what was typed and not entered goes to its writer.
        takeIn();
        await room.leaveBehind();
        if(room!==session) return;
        // Its fields go to what is kept for its writer.
        handOver(null);
        freeze();
        card?.remove();
        conceal();
        kept=true;
        paused=room.id;
        closed();
        shelve();
      } finally {
        handing=false;
        hush();
        // Another document is open by now. What was left for the writer of this one still has its card.
        if(room!==session){ shelve(); rest(); }
      }
      await vacate();
      // All of that took a while. Nobody is signed out on the word of somebody who is gone: not
      // after the panel was closed, and not if the writer is here again.
      const still=await owned(work).then(()=>"409",({message})=>message);
      if(room!==session || leaving) return;
      if(visit.over || !foreign(still)) return again(room.id,wrong(foreign(still)?"409":still));
      // Signing out asks more, and that takes a while as well. This is asked right before each request.
      return signOut(async()=>{
        const now=await owned(work).then(()=>"409",({message})=>message);
        return !foreign(now)?now:visit.over || !panel.open || room!==session?"409":"";
      },{name});
    }
    await signOut(undefined,{name});
  }));
  /** Takes what was typed and not entered into the document, which is covered by now. What the document
      does not take is kept for its writer like a draft. */
  function takeIn() {
    const field=shown?.pending(), text=field?.value, name=field?.getAttribute("aria-label");
    if(!field) return;
    unwritten=!ctx.edits();
    content.inert=false;
    try { shown.enter(); }
    finally { hush(); }
    if(unwritten && writer) writer.drafts.push({kind:"entry",name,text});
  }
  /** The same for a page that ends by itself, as when its session does: nothing can be entered any more. The field
      still shows it, also once it has lost the focus: `spent` says so. True if there was something. */
  function takeOut() {
    const field=!shown?.spent && shown?.pending();
    if(!field || !writer) return false;
    shown.spent=true;
    writer.drafts.push({kind:"entry",name:field.getAttribute("aria-label"),text:field.value,...session?.at && {anchor:session.at}});
    return true;
  }
  /** Why it is not certain that the one who is here wrote what the open document has, or nothing. */
  const doubt=room=>owned(workOf(room)).then(()=>"",({message})=>message);
  /** Whether that was an answer. Without one nobody can tell, and it has to be asked again. */
  const foreign=whose=>whose==="owner" || whose==="unproven";
  /** A question about a draft is still there, and somebody may have signed in elsewhere meanwhile. */
  async function recheck(asked) {
    const mine=prompt, room=session, whose=mine && await (asked??doubt(room));
    if(mine && !whose && mine===prompt) {
      mine.unsure=false;
      change.hidden=veiled();
    }
    // Without a proof the question is gone. Why is said where nothing else is.
    if(whose && room===session && !room.over && !mine.turn.visit.over && !leaving && !message.firstChild) say(wrong(whose),...foreign(whose)?[behind(room)]:[]);
  }
  /** Says so, and offers the way on. A draft is only shown if the user is still where they `asked`. */
  async function refuse(why,asked=turn) {
    const room=session, page=writer, link=room?.link, more=[];
    if(why==="copy" || why==="draft" || why==="entry") {
      const whose=room?await doubt(room):"";
      // The next one who opens the panel has not asked, and a way out is not for them.
      if(room!==session || asked.visit.over || !panel.open) return;
      // A draft is shown to be judged, and only to somebody who is known to have written it.
      if(why==="draft") {
        if(room.over) return;
        if(asked!==turn) return prompt || leaving || say(wrong("409"));
        if(whose) return say(wrong(whose),...foreign(whose)?[behind(room)]:[]);
        if(leaving || page!==writer || link!==room.link) return say(wrong("409"));
        unmask();
      }
      // Nor is what was typed in the document.
      if(why==="entry") {
        if(room.over) return;
        if(whose) return say(wrong(whose),...foreign(whose)?[behind(room)]:[]);
        if(leaving || page!==writer || link!==room.link) return say(wrong("409"));
        unmask();
      }
      // None of it is for this account to see, send or discard, and it can go without that.
      if(whose==="owner") return say(wrong(whose),behind(room));
      if(whose==="unproven") more.push(behind(room));
    }
    if(why==="unsent") {
      const ready=asked=>{
        // Meanwhile all of it may have arrived.
        if(room!==session || room.over || !room.unsaved && !room.outbox.length) return false;
        // It would not be in the copy.
        if(shown?.pending()) return void refuse("entry",asked);
        if(!drafts().some(field=>comments.contains(field))) return true;
        void refuse("draft",asked);
      };
      const aside=action(tr("Save a copy or discard them","حفظ نسخة منها أو تجاهلها"),run(async()=>{
        const asked=turn;
        if(!ready(asked)) return;
        // It is about to be shown. Until somebody can tell who is here it goes on waiting as it is.
        try { await owned(workOf(room)); }
        catch({message:code}) {
          if(room===session && !room.over && !asked.visit.over) say(wrong(code),aside,...foreign(code)?[behind(room)]:[]);
          return;
        }
        if(ready(asked)) await room.sealConflict("aside");
      }));
      more.push(aside);
    }
    if(why==="draft") {
      const field=drafts().find(field=>comments.contains(field)), text=field?.value, checked=suggest.checked;
      if(!field) return;
      /** Throws if the question was taken back, or if these are not the words that were shown, or not
          the page and the connection. */
      const same=()=>{
        if(prompt!==mine || mine.edited || !panel.open || room!==session || room.over || page!==writer || link!==room.link || leaving || field.value!==text ||
          !comments.contains(field) || !drafts().includes(field) || field===change && suggest.checked!==checked) throw Error("409");
      };
      selectTab(tabs.firstChild);
      // It has to be seen to be judged. Whether it goes with the comment stays as it was.
      if(field===change) about();
      let busy=false;
      const button=action(tr("Discard this text","تجاهل هذا النص"),async()=>{
        if(busy) return;
        busy=true;
        // Somebody else may have come since this button was shown, or while that is asked.
        try { same(); await owned(workOf(room)); same(); }
        catch({message:code}) {
          // Closed panels forget it, and a newer question or answer stays.
          if(room===session && !room.over && !mine.turn.visit.over && !leaving && (!prompt || prompt===mine)) say(wrong(code),...foreign(code)?[behind(room)]:[]);
          return;
        }
        if(field===change){ forget(); about(); } else field.value="";
        say();
        signOutTool.focus();
      });
      const mine={field,button,turn,link,about:place.textContent};
      say(wrong(why),...more,button);
      prompt=mine;
      if(field===change) choice.hidden=change.hidden=false;
      return field.focus();
    }
    const entry=why==="entry" && shown?.pending();
    if(why==="entry" && !entry) return say(wrong("409"));
    say(wrong(why),...more);
    if(entry && panel.open) entry.focus();
  }
  /** Asks the server to end the session of `mine`. "in" if it refused, and "unsure" if a request may
      still be on its way: it can take effect long after this browser stopped waiting for the answer.
      Each request names the session that was here at first, and the server ends that one or none. So
      whoever signs in later stays, however late it arrives. `mine` has the name from the moment that
      somebody asked to sign out, as `sitting` gave it, and is `sent` if an earlier try sent a request.
      Right before each request it is asked which session is here. If that is another one, if nobody
      can tell, or if `guard` gives a reason, the request is not sent: "409", "unchecked" or that
      reason, and "unsure" after the first one. What was asked before the window got the focus or the
      panel closed is asked again. "others" if it has ended and somebody has signed in since. */
  async function logout(guard,mine) {
    if(mine.name===undefined) return "unchecked";
    if(mine.name==="") return "outdated";
    for(let sent=mine.sent?1:0;;sent++) {
      let look, at;
      do {
        look=looks;
        at=turn.visit;
        const now=await sitting();
        if(now===null) return sent?"out":"already";
        if(now==="") return sent?"unsure":"outdated";
        if(now===undefined) return sent?"unsure":"unchecked";
        if(now!==mine.name) return sent?"unsure":"409";
      } while(look!==looks || at!==turn.visit);
      const why=await guard?.();
      if(why) return sent?"unsure":why;
      const answer=await reach("/v1/live/signout","POST",{"live-session":mine.name}).then(({status})=>status,()=>0);
      // An answer that got lost may have been a yes. And after one that came, somebody else may be here.
      const now=await sitting();
      if(now===null) return "out";
      if(answer===204 && now!==mine.name) return now===undefined?"out":"others";
      if(sent) return "unsure";
      // Another session was here when it arrived, and nothing was done.
      if(answer===412) return "409";
      if(answer>=400 && answer<500) return "in";
      await new Promise(resolve=>setTimeout(resolve,1000));
    }
  }
  /** Ends the session of this browser at this host, and nothing else: no sharing, and not what the
      identity provider knows. Gives what is left to do once the panel may be used again. */
  async function leave(guard,mine) {
    const room=session, asked=turn, why=blocked();
    if(why) return ()=>refuse(why,asked);
    // Who asks is who is here now, not who has signed in by the time that the document is closed.
    const name="name" in mine?mine.name:sitting();
    // Look before leaving the room. Nothing is left to chance by it: the lock below decides.
    let held;
    try { held=(await navigator.locks.query()).held.filter(({name})=>name===ROOM); }
    catch { throw Error("locks"); }
    if(held.some(({mode})=>mode==="exclusive")) throw Error("leaving");
    if(held.length>(occupied?1:0)) throw Error("tabs");
    mine.name=await name;
    // Somebody may have gone on writing until here.
    if(room!==session) throw Error("409");
    const late=blocked();
    if(late) return ()=>refuse(late,asked);
    say(tr("Signing out…","جارٍ تسجيل الخروج…"));
    const live=!!room && !room.over, back=live?room.id:paused;
    if(live) {
      // Leave first: a room that hears of it on its own takes it for a revocation.
      room.dispose();
      freeze();
      kept=true;
      closed();
    }
    await vacate();
    let end;
    try { end=await navigator.locks.request(ROOM,{ifAvailable:true},lock=>lock?logout(guard,mine):"tabs"); }
    catch { end="locks"; }
    if(end==="unsure" && back) {
      paused=back;
      return ()=>again(back,wrong("unsure"),action(tr("Try to sign out again","إعادة محاولة تسجيل الخروج"),()=>locked() || signOut(undefined,{name:mine.name,sent:true})));
    }
    if(!["out","already","others"].includes(end)) {
      const words=wrong(end==="in" || end==="unsure"?"signout":end);
      // For another account, or if nobody can tell, the document is not opened by itself.
      const wait=["409","unchecked","identity","outdated"].includes(end);
      if(live && wait) paused=back;
      if(!live || wait) return ()=>paused?again(paused,words):say(words);
      return async()=>{
        say(words);
        const goal=aimAt(back);
        try { await join(back,undefined,undefined,goal); } catch { /* Said below, with the way back. */ }
        if(goal!==aim) return;
        if(session===room) again(back,words); else say(words);
      };
    }
    clearTimeout(waiting);
    session=shown=last=company=paused=null;
    known={at:0};
    marked=[];
    handOver(null);
    bare();
    // No answer to what was asked before this counts any more, and nothing that it was about comes back.
    settled=++question;
    ends++;
    era++;
    here=undefined;
    trail=way=null;
    ways.length=0;
    aim={};
    decided();
    scope();
    shelve();
    if(/^#live\//.test(location.hash)) noAddress();
    status.textContent="";
    delete status.dataset.state;
    delete side.dataset.app;
    launch.textContent=label();
    side.replaceChildren(downloads);
    signed(end==="others");
    begin();
    say(end==="already"?tr("You were already signed out.","كنت قد سجّلت الخروج من قبل."):
      end==="others"?tr("You are signed out. Somebody has signed in again in this browser since then, and stays signed in.",
        "سُجّل خروجك. سجّل أحدهم الدخول من جديد في هذا المتصفح بعد ذلك، وسيبقى مسجّل الدخول."):
      tr("You are signed out of Maktab in this browser. You may still be signed in with your identity provider.",
        "سُجّل خروجك من مكتب في هذا المتصفح. قد تظل مسجّل الدخول لدى مزوّد الهوية."));
    return ()=>(signedIn?signOutTool:signin).focus();
  }
  const signOut=(guard,mine={})=>run(async()=>{
    if(locked()) return;
    let next;
    leaving=true;
    hush();
    try { next=await leave(guard,mine); }
    catch(error) {
      // The document was left already, and the way back has to stay.
      if(!paused || session && !session.over) throw error;
      next=()=>again(paused,wrong(error.message));
    } finally {
      leaving=false;
      hush();
      if(late) {
        late=false;
        void recheck();
        void lift(true);
      }
    }
    await next();
  })();

  // ---- The beginning ----
  /** What the application has open, with everything that was typed. */
  async function current() {
    const copy=await globalThis.maktabLocalCopy?.();
    if(!copy) throw Error("nothing");
    const {restore,unpack}=await import(recovery), data=unpack(new Uint8Array(copy));
    const {result,partial}=data.count===0 && data.original.length?{result:data.original}:await restore(data);
    if(!result || partial) throw Error("partial");
    return {bytes:new Uint8Array(result),ending:data.ext};
  }
  // Older hosts only return the account. Never infer upload support from the page or a room.
  const nativeExtensions=Object.values(nativeFormats);
  /** Whom an answer is about. `name` is of one account, also if others have the same subject. Older
      servers do not give it. */
  const accountOf=answer=>{
    const {subject,account:name}=answer??{};
    return typeof subject==="string" && subject.trim()?{subject,name:typeof name==="string" && name || undefined}:null;
  };
  // An answer with a name and one without cannot be compared, so that counts as a change.
  const sameAccount=(a,b)=>!!a && !!b && a.subject===b.subject && a.name===b.name;
  /** The account of this browser with the name of the sign-in: see `signedAs`. */
  async function aboutAccount() {
    const response=await request("/v1/live");
    if(!response.ok) throw Error(String(response.status));
    return {...await response.json(),sitting:response.headers.get("live-session")??""};
  }
  /** An offer is also about the sign-in that it was made to. Older servers do not tell accounts with one subject apart.
      A server that gives the sign-in no name cannot say whether the one who agreed is still here. So it gets no originals. */
  function offered(account) {
    const {subject,sitting="",originalUploadFormats:allowed}=account??{};
    if(typeof subject!=="string" || !subject.trim() || !sitting || !Array.isArray(allowed) || !allowed.length ||
      allowed.length>nativeExtensions.length || new Set(allowed).size!==allowed.length ||
      !allowed.every(ext=>nativeExtensions.includes(ext))) return null;
    return {sitting,allowed};
  }
  const sameOffer=(a,b)=>!!a && !!b && a.sitting===b.sitting && a.allowed.length===b.allowed.length && a.allowed.every(ext=>b.allowed.includes(ext));
  async function prepareOriginal({bytes,ending},offer) {
    if(!bytes || !nativeExtensions.includes(ending)) throw Error("unsupported");
    if(!offer?.allowed.includes(ending)) throw Error("noOriginal");
    return nativeSource(bytes,ending).catch(error=>{
      if(error.message==="too_large") throw Error("413");
      throw error;
    });
  }
  /** `who` began this, and it is created for nobody else. `confirm` throws if what the server says
      now, or the page, no longer allows it. Nothing may be waited for between that and the upload.
      `asks` is called right before each request that tells who is here, and throws if the panel was
      opened again since. `heard` is false if whoever asked later has an answer already. `goal` is the
      opening of what is created. */
  async function create(upload,who,confirm,asks,heard,goal) {
    const page=content.querySelector(".live-begin");
    // An older server takes no name. Then this is as close as it gets.
    if(confirm || !who.name) {
      let answer;
      // Somebody else may have come with the window getting the focus, or the panel has heard of them
      // since. Then it is asked again.
      for(;;) {
        const look=looks;
        asks();
        try { answer=await aboutAccount(); }
        catch(error) {
          if(look===looks) throw error;
          continue;
        }
        if(look===looks && (confirm || heard(answer))) break;
      }
      if(confirm) confirm(answer);
      else if(!sameAccount(accountOf(answer),who)) throw Error("accountChanged");
    }
    asks();
    const res=await fetch("/v1/live",{...upload,method:"POST",headers:{...upload.headers,...who.name && {"live-actor":who.name}},
      credentials:"same-origin",cache:"no-store",redirect:"error"});
    if(res.status===412) {
      // The same account may have signed in again. It has not agreed to send an original by that.
      const again=(await res.json().catch(()=>null))?.error==="session";
      throw Object.assign(Error(again?"offerChanged":"accountChanged"),{refused:true});
    }
    if(!res.ok) throw Error(String(res.status));
    const {id}=await res.json();
    Object.assign(goal,{id,made:true});
    decided();
    // The panel was opened again meanwhile, and another document was asked for in it. That one stays, if
    // there is one.
    try { await turnOf(goal); } catch { return beside(goal); }
    // It exists from here on. Whatever happens now, there is a way to it, for whoever it belongs to.
    trail={id,who:goal.who,era:goal.era,ends:goal.ends,made:true};
    // Somebody else may be here since the window got the focus or the panel was opened again. Then the address
    // waits until it is known who that is.
    const sure=goal.look===looks && goal.visit===turn.visit;
    if(sure && theirs(trail)) history.replaceState(null,"","#live/"+id); else noAddress();
    if(!sure) void survey();
    try { await join(id,undefined,undefined,goal); }
    catch(error) {
      if(goal!==aim) return;
      // Nothing is on its way any more that could say where it is: see `sharing`.
      if(trail?.id===id) trail.failed=true;
      const code=codeOf(error), foreign=["403","404"].includes(code), now=content.querySelector(".live-begin");
      // It may be somebody else, of whom nobody here has heard yet.
      if(foreign) { signin.hidden=false; void survey(); }
      // If the panel was opened again meanwhile, what it offers now belongs to who is here.
      if(!now || now===page) content.replaceChildren();
      again(id,foreign?tr("The document was shared, but the account that is signed in now cannot open it. Sign in with the account that shared it.",
        "تمت مشاركة المستند، لكن الحساب المسجّل الآن لا يستطيع فتحه. سجّل الدخول بالحساب الذي شاركه."):
        code==="turned"?tr("The document was shared, but the sign-in changed while it was being opened. Open it again with the account that shared it.",
          "تمت مشاركة المستند، لكن تسجيل الدخول تغيّر أثناء فتحه. افتحه من جديد بالحساب الذي شاركه."):wrong(code));
    }
  }
  async function shareVisible(found,who,asks,heard,goal) {
    let made;
    if(found.nodes) made=found;
    else try { made=await read(found.bytes,found.ending); }
    catch(error){ throw Error(error.message==="budget_exceeded"?"413":"unsupported"); }
    const {threads,...visible}=made;
    await create({headers:{"content-type":"application/json"},body:JSON.stringify(visible)},who,undefined,asks,heard,goal);
  }
  function localDownloads(app) {
    downloads.replaceChildren();
    if(!globalThis.maktabLocalCopy || !Object.hasOwn(formats,app) || app==="wathaeq") return;
    const output=el("select");
    output.setAttribute("aria-label",tr("Download format","صيغة التنزيل"));
    for(const ext of formats[app]) output.append(new Option(ext.toUpperCase(),ext));
    const save=action(tr("Download locally","تنزيل محلي"),run(async()=>{
      const ext=output.value;
      const {bytes,ending}=await current();
      const result=await convertLocal(bytes,ending,ext);
      const link=el("a");
      Object.assign(link,{href:URL.createObjectURL(new Blob([result])),download:"maktab-copy."+ext});
      link.click();
      setTimeout(()=>URL.revokeObjectURL(link.href),60000);
    }));
    downloads.append(el("p",tr("A local copy keeps visible content. Formatting, notes and comments may be lost.",
      "تحتفظ النسخة المحلية بالمحتوى الظاهر وقد تفقد التنسيق والملاحظات والتعليقات.")),output,save);
  }
  function begin() {
    const app=document.querySelector("#main-workspace")?.dataset.editor, file=el("input"), pick=el("label",tr("Share a file: ","مشاركة ملف: "));
    const byDefault=historyNotice()+" "+tr("By default only visible content is uploaded.","افتراضيًا يُرفع المحتوى المرئي فقط.");
    const start=el("div",null,"live-begin"), notice=el("p",byDefault), review=el("label"), original=el("input");
    original.type="checkbox";
    // `owner` is the account that was last seen here, also while nobody is signed in.
    let offer, owner, loading=false;
    function showOffer(found) {
      offer=found;
      original.checked=false;
      notice.textContent=offer?byDefault:historyNotice()+" "+tr("Only visible content is uploaded.","يُرفع المحتوى المرئي فقط.");
      if(!offer) return review.remove();
      review.replaceChildren(original,tr("Share the original file with editors, including deleted revisions, speaker notes and properties.",
        "مشاركة الملف الأصلي مع المحررين، بما فيه المراجعات المحذوفة وملاحظات المتحدث والخصائص."));
      if(offer.allowed.length<nativeExtensions.length) review.append(" ("+offer.allowed.join(", ").toUpperCase()+")");
      if(!review.isConnected) notice.after(review);
    }
    // Consent ends with the account that gave it, whichever request hears first that nobody is here.
    withdrawOffer=()=>{ if(start.isConnected) showOffer(null); };
    /** What the answer to question `mine` says: who is here and what they may share, or with `out` that
        nobody is signed in. False if a later question has its answer already, or if the panel was opened
        again, and then nothing changes.
        Consent stays only with the account and the sign-in that gave it, and with what was offered. */
    function learn(mine,answer,out=false) {
      if(!start.isConnected || !latest(mine)) return false;
      if(leaving) return true;
      const now=accountOf(answer), fresh=offered(answer);
      if(out || !sameAccount(now,owner) || !sameOffer(fresh,offer)) showOffer(fresh);
      owner=now??owner;
      seen(now);
      if(out || now) signed(!out);
      return true;
    }
    // Passive discovery can fail closed. Retry on returning from sign-in in another tab.
    async function discover() {
      if(!start.isConnected) return window.removeEventListener("focus",discover);
      if(loading || leaving || !panel.open) return;
      loading=true;
      let out, account, mine, look;
      do {
        mine=++question;
        look=looks;
        const who=signedAs();
        met={look,who};
        const answer=await who;
        out=answer.subject===null;
        account=!out && "sitting" in answer?answer:undefined;
      // The window got the focus meanwhile, and somebody else may be here with it.
      } while(look!==looks && start.isConnected && panel.open && !leaving);
      loading=false;
      const now=accountOf(account), moved=!!owner && !!now && !sameAccount(now,owner), before=signedIn;
      // This page is gone, but the way back to what was shared still depends on who is here.
      if(!start.isConnected && !session && !leaving && (out || now) && latest(mine)) { seen(now); signed(!out); }
      if(!start.isConnected || !panel.open || leaving) return;
      if(!out && !account) {
        if(mine>=settled && !offer) showOffer(null);
        return;
      }
      if(!learn(mine,account,out) || !out && !now) return;
      // What was said about the account before is no longer true. A way back to a document stays.
      const back=way?.isConnected?[way]:[];
      if(before===out) say("",...back);
      if(moved) say(tr("Another account is signed in now. What you share from here on belongs to it.","سُجّل الدخول الآن بحساب آخر. ما تشاركه من الآن سيكون تابعًا له."),...back);
    }
    /** What is said about an upload of a page that is gone. What there is to read or to press by now stays. */
    function apart(words,goal=aim) {
      if(goal===aim && !session && !message.querySelector("a,button")) return Error(words);
      toast(panel,wrong(words));
      return superseded();
    }
    /** Somebody began to share before the panel knew who they are. This finds out, and no more. */
    async function meet() {
      const mine=++question, answer=await aboutAccount().catch(error=>{
        // Nothing was begun, and this page is gone.
        if(!start.isConnected) throw superseded();
        // Whoever asked later has heard otherwise.
        if(error.message==="401" && !learn(mine,null,true)) throw Error("whose");
        throw error;
      }), now=accountOf(answer);
      if(!now) throw Error("unavailable");
      if(!start.isConnected || leaving) return;
      learn(mine,answer);
      throw Error("whose");
    }
    /** Whoever is known here when it begins is whom it is for, however long it takes. If nobody
        is, the next try is a decision about the account that was found. Each request of it that tells
        who is here has its own place among the questions, whatever is shared: a refusal counts only if
        nobody has heard otherwise since. */
    const sharing=fn=>()=>{
      const who=owner, had=offer, same=()=>offer===had && sameAccount(owner,who);
      let last;
      return run(who?()=>inside(async()=>{
        const goal=Object.assign(aimAt(undefined,true),{who});
        // What could not be opened before had its way back in the words that are gone now, and the address is
        // for the next one.
        if(trail?.failed) beside(trail);
        /** Whoever opened the panel again has a page of their own, and nothing here is about them. The same
            if something newer was begun: what that one says stays. */
        const passed=code=>{
          if(!start.isConnected) throw apart(["401","accountChanged"].includes(code)?"reopened":code,goal);
          if(goal!==aim) throw apart(code,goal);
        };
        try {
          return await fn(who,()=>{
            if(!start.isConnected) throw Error("reopened");
            last=++question;
          },answer=>learn(last,answer),goal);
        } catch(error) {
          const {message:code}=error;
          if(silent(error)) throw error;
          if(!start.isConnected || code!=="401" && code!=="accountChanged" && !error.refused) { passed(code); throw error; }
          if(code==="401" && learn(last,null,true)) { passed(code); throw error; }
          // They are told, and the next try is a new decision. What somebody has agreed to since, for
          // another account or offer, is theirs.
          if(same()) original.checked=false;
          if(code==="401") { passed("whose"); throw Error("whose"); }
          const mine=++question;
          let out=false;
          const answer=await aboutAccount().catch(({message})=>{ out=message==="401"; });
          // That took a while. All that is there by now belongs to whoever opened the panel again.
          if(!start.isConnected) passed(code);
          if(out || accountOf(answer)) {
            if(learn(mine,answer,out) && out) { passed("401"); throw Error("401"); }
          } else if(same() && latest(mine)) {
            // Nobody can tell. Then the next try finds out first.
            owner=undefined;
            showOffer(null);
          }
          passed(code);
          throw error;
        } finally { if(!goal.id) giveUp(goal); }
      }):meet,look=>met?.look===look?met.who:null)();
    };
    const share=source=>given=>{
      // What was agreed to when this began, and for which offer.
      const requested=original.checked, expected=offer;
      return sharing(async(who,asks,heard,goal)=>{
        const found=await source(given);
        if(!found) return;
        if(!requested) return shareVisible(found,who,asks,heard,goal);
        const upload=await prepareOriginal(found,expected);
        // Somebody else can come after the last answer as well. The server takes it only for the sign-in that agreed.
        upload.headers={...upload.headers,"live-session":expected.sitting};
        // Recheck consent and the complete offer after everything else. Only passive discovery
        // swallows request errors. A failed upload check must still prompt sign-in or retry.
        await create(upload,who,answer=>{
          const fresh=offered(answer), now=accountOf(answer);
          heard(answer);
          if(!fresh || !sameAccount(now,who) || !sameOffer(fresh,expected) || expected!==offer) {
            // What was agreed to since then, for another offer, stays.
            if(expected===offer) original.checked=false;
            throw Error(fresh?"offerChanged":"noOriginal");
          }
          if(!panel.open || !start.isConnected || !original.checked) throw Error("noOriginal");
        },asks,undefined,goal);
      })();
    };
    title.textContent=label();
    localDownloads(app);
    file.type="file";
    file.accept=".docx,.xlsx,.pptx,.vsdx,.pdf,.csv,.tsv,.txt,.md,.odt,.ods,.odp,.odg,.svg,.drawio,.mktb,.json";
    const shareFile=share(async chosen=>({bytes:new Uint8Array(await chosen.arrayBuffer()),ending:chosen.name.split(".").at(-1).toLowerCase()}));
    file.onchange=()=>{
      const [chosen]=file.files;
      // Before anything can fail: selecting the same file after a refusal must fire change again.
      file.value="";
      if(chosen) return shareFile(chosen);
    };
    pick.append(file);
    content.replaceChildren(start);
    start.append(
      el("p",tr("The text, cells, shapes and notes of the whole document are shared. Everybody who may edit can also see its history.",
        "تتم مشاركة نصوص المستند كله وخلاياه وأشكاله وملاحظاته. يمكن لكل من يحق له التعديل عرض سجله أيضًا.")),
      notice,
      ...globalThis.maktabLocalCopy?[action(tr("Share the open document","مشاركة المستند المفتوح"),share(current))]:[],
      pick,...["nosos","jadawel","shara2e7","rosoom"].includes(app)?[action(tr("Start an empty one","بدء مستند فارغ"),sharing((who,asks,heard,goal)=>shareVisible(blank(app),who,asks,heard,goal)))]:[],signin,companyRow=companyLogin());
    companyRow.hidden=!!signedIn;
    discover();
    window.addEventListener("focus",discover);
    operators(start);
  }
  /** Only whoever runs the service has a way from here to all organizations. */
  function operators(start) {
    api("/v1/live/organization").then(({operator,mfa})=>{
      if(!operator || !start.isConnected) return;
      const row=el("div",null,"juice");
      row.append(press("btn-outline",tr("Organizations","المؤسسات"),()=>openOrganizations({...panelTools,api,mfa})));
      start.append(row);
    }).catch(()=>{});
  }
  function show() {
    if(!panel.open) {
      watchUnder.disconnect();
      under.clear();
      const below=[...document.querySelectorAll("dialog:modal")].filter(box=>!panel.contains(box));
      panel.showModal();
      for(const box of below) {
        under.add(box);
        watchUnder.observe(box,{attributes:true,attributeFilter:["open"]});
      }
    }
    shield(true);
  }
  function open() {
    const closed=!panel.open;
    if(closed) cover();
    show();
    if(closed) {
      void veil?.look();
      void lift(true);
    }
    if(!session && !leaving) begin();
    if(closed) void identify();
    if(closed && session) void survey();
  }
  launch.onclick=open;
  /** For who signs in with their organization: its name decides where they are sent. */
  function companyLogin() {
    const row=el("div",null,"juice invite-row"), name=el("input",null,"text-input"), go=press("btn-outline",tr("Sign in with your organization","تسجيل الدخول عبر مؤسستك"),()=>{
      const handle=name.value.trim().toLowerCase();
      if(!/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(handle)) return name.focus();
      window.open("/v1/live/login?org="+handle,"_blank","noopener");
    });
    name.placeholder=tr("Organization","المؤسسة");
    name.setAttribute("aria-label",name.placeholder);
    name.dir="ltr";
    name.autocomplete="organization";
    name.onkeydown=event=>{ if(event.key==="Enter") go.click(); };
    row.append(name,go);
    return row;
  }
  const link=/^#s\/([a-f0-9]{96})$/.exec(location.hash), invited=/^#live\/([a-f0-9-]{36})$/.exec(location.hash);
  /** Opens what this page was called for. */
  const arriving=(fn,id)=>run(tried=>{ const goal=aimAt(id); return towards(goal,()=>inside(()=>fn(goal,tried))); });
  if(link) {
    // The secret must not stay in the address or in the history.
    history.replaceState(null,"","/");
    show();
    title.textContent=label();
    const pass=input(tr("Passcode, if you were given one","رمز المرور إن أُعطيت واحدًا"),"password");
    content.append(pass,action(tr("Open the shared document","فتح المستند المشترك"),arriving(async goal=>{
      const {id,offered:more}=await numbered(()=>api("/s/"+link[1],{password:pass.value}));
      goal.id=id;
      pass.value="";
      await join(id,undefined,undefined,goal);
      if(more && goal===aim) say(more==="editor"?tr("To edit, sign in and open the link again.","للتعديل، سجّل الدخول ثم افتح الرابط من جديد."):
        tr("To comment, sign in and open the link again.","للتعليق، سجّل الدخول ثم افتح الرابط من جديد."),signin);
    })));
  } else if(invited) {
    show();
    title.textContent=label();
    const enter=arriving(async (goal,tried)=>{
      // Nothing is asked while another tab signs out. Each try has its own answer.
      const id=invited[1], look=looks, {visit}=turn, asker=tried.who=signedAs();
      let before=asker.then(({subject})=>subject);
      let store, pending=false;
      try {
        store=await previous(id);
        pending=await store?.hasPending();
      } catch { /* Unavailable storage must not hide the room's access response. */ }
      const recoverLogin=()=>goal===aim?say(tr("Sign in to recover your edits","سجّل الدخول لاسترداد تعديلاتك"),signin):beside(goal);
      // The room also returns 403 for anonymous requests. Check for an expired cookie first.
      let info;
      try {
        if(pending && await before===null) return recoverLogin();
        info=await numbered(()=>roomInfo(id));
      }
      catch(error) {
        if(error.message==="401" && pending) return recoverLogin();
        if(pending && ["403","404"].includes(error.message)) {
          // It is a revocation only if the answer names whoever wrote these rows. Otherwise it may
          // be about somebody else, or about nobody who is signed in.
          if(error.message==="403" && error.actor && error.actor===writerOf(id)) {
            try { await store.clear(); } catch { /* Preserve the original access error. */ }
          } else if(await whoami()===null) return recoverLogin();
        }
        throw error;
      }
      finally { store?.close(); }
      // Somebody else may be here since, so neither answer counts any more.
      if(look!==looks || visit!==turn.visit) info=before=undefined;
      await join(id,info,before,goal);
    },invited[1]);
    content.append(action(tr("Try again","إعادة المحاولة"),enter));
    enter();
  } else open();
}
