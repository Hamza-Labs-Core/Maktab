// The panel of a shared document. The launcher asks for it when somebody shares a document or
// opens a shared one, so the cold start carries nothing of it.
import { cellPlace } from "./live-document.mjs";
import { Session, edits, isOf } from "./live-session.mjs";
import { clearEnded, clearRevoked, generationOf, held, holding, holds, noted, previous, provision, projectionJournal } from "./live-journal.mjs";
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
/** The right has ended, and the device did not delete what was written under it. */
const UNDELETED=["Your right to edit this document has ended, but edits that were not sent could not be deleted from this device. They are still there, encrypted. When you open the document again in this tab, your access is checked again before they are deleted.",
  "انتهت صلاحيتك لتعديل هذا المستند، لكن تعذّر حذف التعديلات التي لم تُرسل من هذا الجهاز. ما زالت محفوظة عليه ومشفّرة. عندما تفتح المستند من جديد في علامة التبويب هذه، يُتحقق من صلاحيتك مرة أخرى قبل حذفها."];
/** The same, and the device does not say whether there is anything. */
const UNREAD=["Your right to edit this document has ended. It could not be checked whether this device still has edits that were not sent. If it does, they are encrypted. When you open the document again in this tab, your access is checked again before they are deleted.",
  "انتهت صلاحيتك لتعديل هذا المستند. تعذّر التحقق مما إذا كانت على هذا الجهاز تعديلات لم تُرسل. إن وُجدت فهي مشفّرة. عندما تفتح المستند من جديد في علامة التبويب هذه، يُتحقق من صلاحيتك مرة أخرى قبل حذفها."];
const WRONG={
  journal:["Local storage failed. Save a separate copy before closing this tab.","تعذّر الحفظ على هذا الجهاز. احفظ نسخة مستقلة قبل إغلاق علامة التبويب."],
  loss:["Some changes cannot be preserved. Save a copy without history instead.","يتعذّر الاحتفاظ ببعض التغييرات. احفظ نسخة بدون سجلّ."],
  unsafe:["The editor refused this export. For a protected PDF, save the notes as XFDF.","رفض المحرّر التصدير. احفظ ملاحظات ملف PDF المحمي بصيغة XFDF."],
  integrity:["The original file could not be verified.","تعذّر التحقق من الملف الأصلي."],
  changed:["The copy could not be verified. Nothing was saved.","تعذّر التحقق من النسخة. لم يُحفظ شيء."],
  403:["You have no access to this document.","لا تملك صلاحية الوصول إلى هذا المستند."],
  ended:["Your right to edit this document has changed.","تغيّرت صلاحيتك لتعديل هذا المستند."],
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
  412:["Another account is signed in now. Nothing was changed.","سُجّل الدخول الآن بحساب آخر. لم يتغيّر شيء."],
  413:["This document is too large to share.","هذا المستند أكبر من أن تتم مشاركته."],
  429:["You have reached your limit for shared documents.","وصلت إلى الحد الأقصى للمستندات المشتركة."],
  budget_exceeded:["The shared document is full. This change was not made.","المستند المشترك ممتلئ. لم يتم هذا التغيير."],
  dismissed:["Some edits depend on a value that you dismissed, so they were not sent.","تعتمد بعض التعديلات على قيمة تجاهلتها، لذلك لم تُرسل."],
  invalid:["This value is not possible here.","هذه القيمة غير ممكنة هنا."],
  unreadable:["This file could not be read.","تعذّرت قراءة هذا الملف."],
  unsupported:["This kind of file cannot be shared yet.","لا يمكن مشاركة هذا النوع من الملفات بعد."],
  noOriginal:["The original file cannot be shared here. Nothing was uploaded.","لا يمكن مشاركة الملف الأصلي هنا. لم يُرفع أي شيء."],
  offerChanged:["Your account or sharing options changed. Nothing was uploaded. Review the options and try again.",
    "تغيّر حسابك أو تغيّرت خيارات المشاركة. لم يُرفع أي شيء. راجع الخيارات وأعد المحاولة."],
  unsent:["The document is not fully saved yet. Wait until it says “Saved”, then sign out.","لم يكتمل حفظ المستند بعد. انتظر حتى تظهر «تم الحفظ» ثم سجّل الخروج."],
  copy:["Save or discard your unsent edits first, then sign out.","احفظ تعديلاتك التي لم تُرسل أو تجاهلها أولًا، ثم سجّل الخروج."],
  draft:["Send or clear the comment you are writing, then sign out.","أرسل التعليق الذي تكتبه أو امسحه، ثم سجّل الخروج."],
  entry:["Something that you typed in this document was not entered yet. Press Enter there to keep it, or Escape to leave the cell as it was, then sign out.",
    "كتبت شيئًا في هذا المستند ولم تُدخله بعد. اضغط Enter هناك للاحتفاظ به، أو Escape لتبقى الخلية كما كانت، ثم سجّل الخروج."],
  tabs:["A shared document is open in another tab. There, press Enter to keep what you are still typing, or Escape to leave the cell as it was. Wait until it says “Saved” and send or clear your comments. Then close the whole tab, not only this panel, and sign out here.",
    "يوجد مستند مشترك مفتوح في علامة تبويب أخرى. اضغط Enter هناك للاحتفاظ بما ما زلت تكتبه، أو Escape لتبقى الخلية كما كانت. انتظر حتى تظهر «تم الحفظ» وأرسل تعليقاتك أو امسحها. ثم أغلق علامة التبويب كلها، لا هذه اللوحة فقط، وسجّل الخروج من هنا."],
  stopCopy:["Some of your work was not sent, and the file would not have it. Send, save or discard it above, then stop sharing.",
    "بعض عملك لم يُرسل ولن يتضمنه الملف. أرسله أو احفظه أو تجاهله في الأعلى، ثم أوقف المشاركة."],
  stopDraft:["Send or clear the comment you are writing, then stop sharing.","أرسل التعليق الذي تكتبه أو امسحه، ثم أوقف المشاركة."],
  stopOther:["This tab keeps unsent work of another account for this document. That account has to save or discard it here first. Stopping from a tab without it also works.",
    "تحتفظ علامة التبويب هذه بعمل لم يُرسل لحساب آخر في هذا المستند. على ذلك الحساب حفظه أو تجاهله هنا أولًا. ويمكنك أيضًا إيقاف المشاركة من علامة تبويب لا تحتوي عليه."],
  stopTabs:["Another tab of this browser has edits to this document that were not sent. Wait there until it says “Saved”, then stop sharing. If that tab is closed, open the document again to send them.",
    "في علامة تبويب أخرى من هذا المتصفح تعديلات على هذا المستند لم تُرسل. انتظر هناك حتى تظهر «تم الحفظ» ثم أوقف المشاركة. وإن كانت مغلقة فافتح المستند من جديد لإرسالها."],
  stopUnread:["It cannot be checked whether the server still keeps edits from this device that were not sent. Sharing goes on. Check your connection, then try again.",
    "لا يمكن التأكد مما إذا كان الخادم لا يزال يحتفظ بتعديلات من هذا الجهاز لم تُرسل. تستمر المشاركة. تحقق من اتصالك ثم حاول مرة أخرى."],
  stopEntry:["Something that you typed in this document was not entered yet. Press Enter there to keep it, or Escape to leave the cell as it was, then stop sharing.",
    "كتبت شيئًا في هذا المستند ولم تُدخله بعد. اضغط Enter هناك للاحتفاظ به، أو Escape لتبقى الخلية كما كانت، ثم أوقف المشاركة."],
  stopEntryTabs:["In another tab of this browser, something was typed in this document and not entered yet. Press Enter there to keep it, or Escape to leave the cell as it was, then stop sharing.",
    "في علامة تبويب أخرى من هذا المتصفح كُتب شيء في هذا المستند ولم يُدخل بعد. اضغط Enter هناك للاحتفاظ به، أو Escape لتبقى الخلية كما كانت، ثم أوقف المشاركة."],
  stopHung:["Another tab of this browser has this document open and does not answer. Close that tab, then stop sharing.",
    "هذا المستند مفتوح في علامة تبويب أخرى من هذا المتصفح لا تستجيب. أغلقها ثم أوقف المشاركة."],
  stopLocks:["This browser cannot check your other tabs for unsent work, so sharing goes on. Update the browser or use another one, then stop sharing.",
    "لا يستطيع هذا المتصفح التحقق من وجود عمل لم يُرسل في علامات التبويب الأخرى، لذا تستمر المشاركة. حدّث المتصفح أو استخدم متصفحًا آخر ثم أوقف المشاركة."],
  stopping:["Sharing of this document is being ended in another tab. Nothing can be changed here until that is done.","يجري إيقاف مشاركة هذا المستند في علامة تبويب أخرى. لا يمكن تغيير شيء هنا حتى ينتهي ذلك."],
  stopRefused:["A change of yours was not applied. It is above the document: copy it if you need it and dismiss it, then stop sharing.","لم يُطبَّق أحد تغييراتك. ستجده أعلى المستند: انسخه إن احتجت إليه ثم تجاهله، وبعدها أوقف المشاركة."],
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
  const top=el("div",null,"live-top"), heldBox=el("div",null,"live-held");
  top.append(message,heldBox);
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
  // A window of the application over the panel is not about the document, and its fields go on working.
  const frozenFor=event=>locked() && panel.open && (inPanel(event) || !otherModal());
  // Safari lets waiting work run between this event and the change it announces, and forgets the
  // change when that work touches the field. So what others write waits until the key is through.
  // It has to be the first listener that hears of it: the work begins when one is done.
  window.addEventListener("beforeinput",event=>{
    // Undo reaches the last field that was written in, also when it is inert and has no focus.
    if(frozenFor(event)) return event.preventDefault();
    const go=panel.contains(event.target) && session?.hold();
    if(go) setTimeout(go);
  },true);
  // Not every browser asks before it undoes something. So the keys for it do nothing either.
  window.addEventListener("keydown",event=>{
    const {key,code}=event, letter=/^[a-z]$/i.test(key)?key.toLowerCase():{KeyZ:"z",KeyY:"y"}[code];
    if(frozenFor(event) && (event.ctrlKey || event.metaKey) && (letter==="z" || letter==="y")) event.preventDefault();
  },true);
  // Undo reaches the last field that was written in, also when it is covered: that would take away what
  // somebody else typed there. In a field that is in use it goes on working.
  const coveredFor=({target})=>(!!masked || !!shrouded) && target instanceof Element && panel.contains(target) && (!target.matches("input,textarea") || !!target.closest("[hidden],[inert]"));
  window.addEventListener("beforeinput",event=>{ if(event.inputType?.startsWith("history") && coveredFor(event)) event.preventDefault(); },true);
  window.addEventListener("keydown",event=>{ if(isUndo(event) && coveredFor(event)) event.preventDefault(); },true);
  const signin=el("a",tr("Sign in","تسجيل الدخول"));
  // In a tab of its own: this one may hold a document that is not saved.
  Object.assign(signin,{href:"/v1/live/login",target:"_blank",rel:"noopener"});
  // `unwritten` is set when the document did not take a change.
  let session, shown, last, kept=true, marked=[], waiting, card, veil=null, unwritten=false;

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
  /** The same with what the refusal has ended on this device: see `entered`. */
  const why=({message:code,left})=>[wrong(code),...left?[tr("Work that was kept on this device until your access ended, and may not have reached the document, can no longer be restored.",
    "ما كان محفوظًا على هذا الجهاز حتى انتهاء صلاحيتك، وربما لم يصل إلى المستند، لم يعد من الممكن استعادته.")]:[]];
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
      const {message:code}=error;
      if(code==="401") signed(false);
      if(code!=="403") return say(...why(error),...code==="401"?[signin]:[]);
      const {who}=tried, moved=look!==looks || visit.over, words=why(error).join(" "), line=document.createTextNode(moved?"":words);
      // Nobody knows whom this was about, and somebody else may be here. The document has not changed either.
      if(moved && !who) return say();
      say(line);
      named={line,words,part:el("span"),asked:0,basis:who,moved};
      message.append(named.part);
      // Otherwise it is asked when the panel is opened again.
      if(panel.open) void identify();
    }
  };
  // The same for what stands in a window over the panel, where the line above is covered. Once the
  // document that it was about is closed, that line has said why, and nothing is added to it.
  const runTool=fn=>async()=>{
    const asked=session, open=asked && !asked.over;
    try { await fn(); }
    catch(error) { if(asked===session && !(open && asked.over) && !silent(error)) toast(panel,tr(...error.message==="404"?["This is not available for this document.","هذا غير متاح لهذا المستند."]:
      WRONG[error.message]??["That did not work. Try again.","تعذّر إكمال الطلب. أعد المحاولة."])); }
  };
  const ctx={
    get session(){ return session; },
    get shown(){ return shown; },
    view:()=>last=session.view??last,
    node:id=>ctx.view()?.get(id),
    locked:()=>locked(),
    edits:()=>edits(session.role) && !!session.model && !session.frozen,
    /** For what shows or decides something that only its writer may see. Throws unless they are here, in
        the same visit, with the same document, connection and right to edit, and `still` says that it is
        about what was on the screen. Gives the last part of that, for when more has to be waited for. */
    async confirm(still) {
      const room=session, page=writer, link=room.link, {visit}=turn;
      const same=()=>{ if(room!==session || room.over || page!==writer || link!==room.link || visit.over || !panel.open || locked() || shrouded || !still()) throw Error("409"); };
      same();
      await granted(room,owned);
      same();
      return same;
    },
    unsure:()=>unsure(),
    vouch:loud=>vouch(loud),
    attest:room=>attest(room),
    outlasts:(...write)=>cells.outlasts(...write),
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
      // Whatever it comes from. A field shows again what the document has.
      if(locked()){ unwritten=true; return false; }
      try {
        const ops=session.edit(change);
        cells.edited(ops);
        return ops;
      }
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
  // `pausing` is the last time that another tab wanted to end the sharing here, until it is known
  // what came of it. It is only about the document that was open then.
  // `retiring` is the document that somebody leaves behind, until the device or this page has all of it.
  // `taking` while the document still takes in what was typed before that.
  let signedIn=null, leaving=false, stopping=false, pausing=null, retiring=null, taking=false, opening=0, paused=null, companyRow=null;
  /** What the server said last about this browser. Only one of the two ways is offered. */
  function signed(now) {
    signedIn=now;
    signin.hidden=now;
    if(companyRow) companyRow.hidden=now;
    equip();
  }
  /** While somebody signs out or ends the sharing, or while what they leave behind is still being put
      away, nothing else may begin. The button for signing out keeps the focus meanwhile. A document that
      is covered cannot be used either, nor what shows it. */
  const quiet=()=>!!pausing && pausing.room===session && !session.over;
  const locked=()=>leaving || stopping || quiet() || !!retiring && !taking;
  function hush() {
    const covered=!!shrouded, out=leaving || !!retiring;
    content.inert=side.inert=locked() || covered;
    heldBox.inert=curtain.inert=locked();
    // One that is modal is not held back by what it stands in.
    for(const dialog of panel.querySelectorAll("dialog")) dialog.inert=locked();
    for(const note of panel.querySelectorAll(".juice-toast")) note.inert=locked() || covered;
    for(const tool of headTools.children) tool.inert=stopping || quiet() || (out || covered) && tool!==signOutTool;
    signOutTool.setAttribute("aria-disabled",String(out));
    // The window got the focus meanwhile, and nobody could ask who is here.
    if(!late || locked()) return;
    late=false;
    queueMicrotask(()=>{
      void recheck();
      void lift(true);
      void vouch();
    });
  }
  const usable=node=>!!node?.isConnected && node!==document.body && node!==panel && activeScope().contains(node) && !node.matches(":disabled") &&
    !node.closest("[inert],[hidden]") && node.getClientRects().length>0 && !["hidden","collapse"].includes(getComputedStyle(node).visibility);
  /** The focus goes back to where it was. A window may have closed or opened meanwhile, and the document
      may have ended: what cannot be used any more gets no focus, and neither does what is under another
      window. Then it goes to something in the window on top. Whoever has gone on elsewhere stays there. */
  function giveBack(at) {
    if(!at || !panel.open || otherModal() || document.activeElement!==at && usable(document.activeElement)) return;
    if(usable(at)) at.focus();
    if(usable(document.activeElement)) return;
    const scope=activeScope();
    if(scope===panel) shut.focus(); else recoverFocus(scope,false);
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
    tidy();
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
    const aside=reason==="aside", desc=el("p",aside?tr("You set these edits aside. Save a copy or discard them.","نحّيت هذه التعديلات جانبًا. احفظ نسخة منها أو تجاهلها."):
      reason==="dismissed"?tr(...WRONG.dismissed)+" "+tr("This copy can still show the dismissed value. Save a copy or discard it.","قد تظهر القيمة التي تجاهلتها في هذه النسخة. احفظ نسخة منها أو تجاهلها."):tr("Your edits conflict with the shared version. The original will stay unchanged.",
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
      // The document still has what was in the copy. From here on nothing covers it for anybody else, and opening
      // the room again can take long or fail. So it goes right away, with what it was last.
      if(session===owner) {
        round++;
        covering=false;
        from=stand=null;
        shown=last=null;
        content.replaceChildren();
        side.replaceChildren();
        bare();
        drape();
      }
      kept=true;
      region.remove();
      shut.focus();
      if(saved) {
        status.dataset.state="saved";
        status.textContent=tr("Copy saved","تم حفظ النسخة");
      }
      owner.dispose();
      await join(owner.id).catch(error=>{ if(!(error instanceof Superseded)) again(owner.id,...why(error)); });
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
    // Another tab has made this copy, and what was open here is not it.
    if(shown && !owner.view) { shown=last=null; bare(); }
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
  // `wasAt` is where somebody was when it was covered, and `late` is set if the window got the focus while the
  // panel was `locked`.
  let masked=null, shrouded=null, doubted=false, wasAt=null, late=false;
  const curtain=el("div",null,"live-curtain");
  curtain.hidden=true;
  curtain.append(el("p",tr("What was being written here is hidden, because nobody could confirm that its writer is still signed in.","أُخفي ما كان يُكتب هنا لأنه تعذّر التأكد من أن كاتبه لا يزال مسجّل الدخول.")),
    action(tr("Show what was being written","إظهار ما كان يُكتب"),()=>{ if(session?.status!=="revoked") say(); void lift(); }));
  const typed=()=>!!fresh.value.trim() || suggest.checked && !covered && suggesting() || replies.size>0 || [...entries.values()].some(entry=>answerOf(entry).value.trim());
  /** Whether the document of a room, and so every copy of it, has edits that the room has not confirmed, or
      that it has refused or not settled. `outdated` if they were deleted with the right to edit, and the page
      still shows the document that has them. `apart` if what was refused does not count, which has a cover of
      its own: see `vouch`. */
  const unconfirmed=(room,apart=false)=>room.over?room.unsent:room.unsaved>0 || room.outdated || room.claims.size>0 || !apart && room.refused.size>0 || room.displayed;
  /** Whether the document shows something that only this page or this device has. */
  const unsentHere=apart=>!!shown && !!session && (!!shown.pending() || !!shown.spent || unconfirmed(session,apart));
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
  function mask(apart=false) {
    const all=!shrouded && unsentHere(apart), words=!masked && typed();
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
    if(!curtain.contains(at)) wasAt=at;
    curtain.lastChild.focus();
  }
  /** Somebody else may be looking. What only its writer may see is covered, and so is what comes back before
      there is a proof. True if something is on its way. */
  function screen(apart=false) {
    const waits=!!session && !session.over && !!(session.unsaved || session.outbox.length || session.withheld.length || session.claims.size || !apart && session.refused.size);
    if(waits) doubted=true;
    mask(apart);
    return waits;
  }
  /** Something of one person has come onto the screen. If the last check has failed, or the panel was
      closed since, it is covered too, and comes back after the next check that succeeds. */
  function unsure() {
    if(!doubted || shrouded || !unsentHere()) return;
    mask();
    if(panel.open) void lift(true);
  }
  /** Only after a proof that its writer is here. */
  function unmask() {
    doubted=false;
    if(!masked && !shrouded) return;
    masked=shrouded=null;
    drape();
    void vouch();
  }
  /** The document itself is gone from the page, so there is nothing to cover. */
  function bare() {
    if(!shrouded) return;
    shrouded=null;
    drape();
  }
  /** Shows it again if its writer is here. `silent` if nobody asked for it. `asked` is the answer that it goes
      by, if that is on its way already. Without a word, a connection that has changed meanwhile is asked about again. */
  async function lift(silent=false,asked,tries=2) {
    if(locked()) return;
    const mine=masked, all=shrouded, room=session, page=writer, link=room?.link, {visit}=turn;
    if(!mine && !all && !asked || !room) return;
    let why=await (asked??doubt(room));
    // Another check may have shown it already.
    if(room!==session || visit.over || mine && !masked || all && !shrouded) return;
    if(!why && (masked!==mine || shrouded!==all || page!==writer || link!==room.link || locked())) why="409";
    if(!why) {
      const inside=curtain.contains(document.activeElement);
      const back=wasAt?.isConnected && !wasAt.disabled?wasAt:null;
      unmask();
      wasAt=null;
      if(inside || !silent) (all && shown?.pending() || (back?.getClientRects().length?back:fresh)).focus();
    } else if(silent) {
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
    const {rev}=room, current=branch?room.view:ctx.view(), native=nativeFormats[room.app]===ext;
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
      const apart=item=>item.note || !current || !room.shows(item), pending=branch.entries.filter(apart).map(intended);
      // The projection shows a dismissed value like any other. So the file names these as well, each with its value.
      const dismissed=branch.entries.filter(item=>!apart(item)).flatMap(rejected);
      if(pending.length || dismissed.length || !text) {
        const copy=text?JSON.parse(new TextDecoder().decode(text)):{app:room.app};
        text=new TextEncoder().encode(JSON.stringify({...copy,...(pending.length || !text) && {pending},...dismissed.length && {dismissed}}));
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
  /** What somebody did, as it can be read in a file. What they have dismissed of it since is named as that. */
  const intended=({op,gone,mends,note,...item})=>op?{...JSON.parse(new TextDecoder().decode(op.intent)),...gone?.length && !mends && {dismissed:gone.map(one=>{ const [target,cell]=JSON.parse(one); return {target,cell}; })}}:note??item;
  /** What of an edit its writer has dismissed since, with the value. What puts such a cell right has none. */
  const rejected=({op,gone=[],mends})=>{
    if(!op || mends) return [];
    const all=JSON.parse(new TextDecoder().decode(op.intent)), cells=new Set(gone);
    return (all.intents??[all]).filter(({kind,id,key})=>kind==="set_attr" && cells.has(JSON.stringify([id,key]))).map(({id,key,value})=>({target:id,cell:key,value}));
  };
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
    // These belong to this document and to the account that opened it. Once it is closed, what is
    // on the screen is about something else: nothing is sent, and a late answer says nothing there.
    const room=session, here=()=>room===session && !room.frozen && room.role==="owner";
    const act=fn=>{
      const go=run(async()=>{ try { await fn(); } catch(error) { if(here()) throw error; } });
      return async()=>{ if(here()) await go(); };
    };
    const ask=async(leaf,body,still)=>{
      const check=()=>{ if(!here()) throw Error("409"); still?.(); };
      check();
      const made=await room.ask(leaf,body,check);
      if(!here()) throw Error("409");
      return made;
    };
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
    const grant=leaf=>act(async()=>{
      const expires=Date.parse(expiry.value);
      if(!(expires>Date.now())) return expiry.focus();
      if(leaf==="invite" && !subject.value.trim()) return subject.focus();
      const made=await ask(leaf,leaf==="link"?{expires,...password.value && {password:password.value}}:{expires,subject:subject.value.trim(),role:role.value});
      password.value="";
      result.hidden=false;
      notice.textContent=made.link?tr("View link created","أُنشئ رابط العرض"):tr("Invite created","أُنشئت الدعوة");
      url.value=made.url;
      url.focus();
      url.select();
      if(made.link) {
        const row=el("p",tr("View link until ","رابط عرض حتى ")+new Date(expires).toLocaleString(document.documentElement.lang));
        row.append(" ",action(tr("Revoke link","إلغاء الرابط"),act(async()=>{ await ask("revoke",{link:made.link}); row.remove(); if(url.value===made.url){url.value="";result.hidden=true;} })));
        links.append(row);
      }
    });
    const stop=action(tr("Save and stop sharing","حفظ وإيقاف المشاركة"),act(async()=>{
      const {rev}=room, same=()=>{
        const why=unfinished();
        if(why) throw Error(why);
        if(room.status!=="saved" || room.rev!==rev) throw Error("409");
      };
      // The end of sharing is the end of everybody's access, and deletes what this device still has.
      const settled=async()=>{
        same();
        await room.writing;
        // The end of sharing also deletes what only the server has of this device's journal. So that is read anew each
        // time: it may have got there after the document was opened here, or after the question was asked.
        try { await room.journal.reconcile?.(value=>room.done(value)); } catch { throw Error("stopUnread"); }
        // What the room has just taken may still be on its way out of the journal.
        let others=await room.journal.hasPending?.();
        for(let i=0;i<5 && others;i++) { await sleep(100); others=await room.journal.hasPending(); }
        if(!here()) throw Error("409");
        same();
        if(others) throw Error("stopTabs");
      };
      /** Whether nothing can have been ended: it was not even asked, or the room refused because of
          the revision. An answer about who is here, or none, leaves it open. */
      const goesOn=({message:code,unsent,refusal},asked)=>!room.over && !["401","403","404","412"].includes(code) && (!asked || unsent || refusal==="changed");
      await settled();
      const end=act(async()=>{
        // It was confirmed twice. The first one goes on, and its end is the end of both.
        if(stopping || retiring) return;
        const active=document.activeElement, at=panel.contains(active)?active:null;
        // A word that is being written is finished first. It counts as an edit like any other.
        at?.blur();
        // Nothing new may begin between the last look and the answer.
        stopping=true;
        let asked=false;
        try {
          hush();
          // That may have written something. This tab lets go of the document only if it is still as it was.
          same();
          await alone(room,async()=>{
            await settled();
            await ask("stop",{savedRev:rev},()=>{ same(); asked=true; });
            // It is over now, and not only when the connection hears of it: what is written until then would be in no file.
            room.revoke();
          },error=>goesOn(error,asked));
        } catch(error) {
          // An answer that was lost may have been a yes. Nothing can be written before that is known.
          if(asked && !goesOn(error,asked) && !await standing(room) && !room.over) room.revoke();
          throw error;
        } finally { stopping=false; hush(); giveBack(at??panel); }
      });
      const safe=await keep();
      if(safe) await end();
      else if(here()) say(tr("Check that the file is in your downloads.","تأكّد من وجود الملف في التنزيلات."),action(tr("I have the file. Stop sharing","لديّ الملف. أوقف المشاركة"),end));
    }));
    const account=input(tr("Account ID","معرّف الحساب"));
    revoke.append(field(account),action(tr("Revoke access","إلغاء الصلاحية"),act(async()=>{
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
    stopArea.append(el("p",tr("A stopped document stays in the Trash for 30 days.","يبقى المستند الموقوف في المهملات ٣٠ يومًا.")),
      el("p",tr("Only this device is checked for edits that were not sent. Anything that still waits on another device is deleted and is not in the file.",
        "يُفحص هذا الجهاز وحده بحثًا عن تعديلات لم تُرسل. وما لا يزال ينتظر على جهاز آخر يُحذف ولا يتضمنه الملف.")),stop);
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
      unsure();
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
      if(cells.veiled()) void vouch();
      remind();
    },
    /** What became of the edits of somebody who was refused. Nothing to say if it was a revocation. */
    ended({why,kept:safe,lost,open,notes}) {
      kept=true;
      // Whoever may still comment sends these with the next visit.
      for(const {note,actor,unsure} of notes) writer.pending.set(note.id,{note,actor,unsure});
      handOver(null);
      shelve();
      // Only now it is known what this tab still has of it, and the document is let go of or not.
      void vacate();
      if(!why) {
        if(lost) say(open?tr("Your access ended. Changes that were not sent or may not have been applied, and are deleted now: "+lost+".","انتهت صلاحيتك. تغييرات لم تُرسل أو ربما لم تُطبَّق وحُذفت الآن: "+lost+"."):
          tr("Your access ended. Changes that were not sent and are deleted now: "+lost+".","انتهت صلاحيتك. تغييرات لم تُرسل وحُذفت الآن: "+lost+"."));
        return;
      }
      signed(why!=="out");
      signin.hidden=false;
      status.textContent=tr("Closed","مغلق");
      launch.textContent=label()+" · "+status.textContent;
      if(why==="other" || why==="unproven" || why==="unknown" && !session.bound) conceal();
      const words=[tr(...{
        stale:["The connection belonged to an earlier sign-in.","كان الاتصال تابعًا لتسجيل دخول سابق."],
        reduced:!lost?["You can no longer edit this document.","لم يعد بإمكانك تعديل هذا المستند."]:
          open?["You can no longer edit this document. Edits that were not sent or may not have been applied are deleted. Deleted now: "+lost+".","لم يعد بإمكانك تعديل هذا المستند. حُذفت التعديلات التي لم تُرسل أو ربما لم تُطبَّق. المحذوف الآن: "+lost+"."]:
          ["You can no longer edit this document. Edits that were not sent are deleted. Deleted now: "+lost+".","لم يعد بإمكانك تعديل هذا المستند. حُذفت التعديلات التي لم تُرسل. المحذوف الآن: "+lost+"."],
        elsewhere:["Access ended for this tab. Another tab has opened or changed the document meanwhile, so nothing was deleted on this device.",
          "انتهت الصلاحية في علامة التبويب هذه. فتحت علامة تبويب أخرى المستند أو غيّرته في هذه الأثناء، لذا لم يُحذف شيء من هذا الجهاز."],
        failed:UNDELETED,
        unread:UNREAD,
        out:["You are signed out.","سُجّل خروجك."],
        other:["Another account is signed in now.","سُجّل الدخول الآن بحساب آخر."],
        unproven:["It cannot be confirmed that the account that is signed in now opened this document. Nothing was sent or deleted.",
          "لا يمكن التأكد من أن الحساب المسجّل دخوله الآن هو الذي فتح هذا المستند. لم يُرسل شيء ولم يُحذف شيء."],
        unknown:["Your access could not be checked.","تعذّر التحقق من صلاحيتك."]}[why])];
      if(safe && why!=="failed") words.push(tr("Your unsent edits are kept on this device, encrypted. Open the document again with the same account to restore them.",
        "تعديلاتك التي لم تُرسل محفوظة على هذا الجهاز ومشفّرة. افتح المستند من جديد بالحساب نفسه لاستعادتها."));
      if(safe===null && why!=="unread") words.push(tr("It could not be checked whether this device has edits of yours that were not sent. Open the document again with the same account to look for them.",
        "تعذّر التحقق مما إذا كانت على هذا الجهاز تعديلات لك لم تُرسل. افتح المستند من جديد بالحساب نفسه للبحث عنها."));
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
    arrived:cells.arrived,
    claims:cells.adopt,
    policy() {
      equip();
      if(!session.history) past?.close();
    },
    unsent({count,open,notes=[],failed,unread}) {
      returned(notes,!session.known);
      const words=[];
      if(count) words.push(open?tr("Changes that were not sent or may not have been applied: "+count+". They are deleted, because you can no longer edit this document.","تغييرات لم تُرسل أو ربما لم تُطبَّق: "+count+". حُذفت لأنه لم يعد بإمكانك تعديل هذا المستند."):tr(count+" changes were not sent: you can no longer edit this document.","لم يُرسل "+count+" من التغييرات: لم يعد بإمكانك تعديل هذا المستند."));
      if(failed) words.push(tr(...UNDELETED));
      if(unread) words.push(tr(...UNREAD));
      if(words.length) say(words.join(" "));
    },
  };
  /** `outlived` is the document whose device still had work from under a right that has ended since. It
      is said for as long as the document is open, after whatever else there is to say. `gone` is the one
      whose next opening has to say it. */
  let outlived=null, gone=null;
  function remind() {
    if(!session || outlived!==session.id || session.over) return;
    const words=tr("Your earlier right to edit this document has ended. Work that was kept on this device until then, and may not have reached the document, can no longer be restored.",
      "انتهت صلاحيتك السابقة لتعديل هذا المستند. ما كان محفوظًا على هذا الجهاز حتى ذلك الحين، وربما لم يصل إلى المستند، لم يعد من الممكن استعادته.");
    if(message.firstChild) message.append(" ",words); else say(words);
  }
  /** Another account is here now. What the one before had on the screen is not for it. */
  function conceal() {
    shown=last=company=null;
    known={at:0};
    title.textContent=label();
    content.replaceChildren();
    bare();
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
  let failures=0, looks=0, vouching=0;
  function unproven() {
    failures++;
    veil?.hide();
    withdraw();
    doubted=true;
    mask();
  }
  async function owned(work,copy=true) {
    for(let asked=failures;;) {
      const look=looks;
      let info, failed;
      try { info=await proof(work,copy); }
      catch(error) {
        failed=error;
        if(asked===failures) asked++;
        unproven();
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
  /** What the room has refused is for its writer, and only for as long as they hold the grant that it was
      written under. Who they are is for `check`. The right and the number of the grant are asked for now:
      the connection may not have heard yet that they have changed. If they have, it finds out, and what
      follows from that is as always. Until then nothing of it is on the screen. */
  async function granted(room,check) {
    const work=workOf(room), look=looks, info=await check(work), may=edits(info.role) || info.waiting===true;
    const now=may && work.generation!==undefined?await generationOf(work.room,work.actor,info.bound).catch(()=>undefined):null;
    if(look!==looks) throw Error("409");
    if(now && now===work.generation) return;
    cells.veil();
    if(now===undefined || may && work.generation===undefined) throw Error("identity");
    if(room===session) room.renew();
    throw Error("ended");
  }
  /** Takes what the room has refused from the screen, and shows it again after that proof. The rest of the
      document stays, unless somebody else is here. `loud` if somebody asked for it. */
  async function vouch(loud=false) {
    const room=session, mine=++vouching, off=()=>mine!==vouching || room!==session || room.over || !panel.open || document.hidden || locked() || !!shrouded;
    cells.veil();
    if(!room?.refused.size || off()) return;
    const code=await granted(room,work=>proof(work,true)).then(()=>"",({message})=>message);
    if(off()) return;
    if(!code) return cells.unveil();
    if(foreign(code)) unproven();
    if(loud && code!=="ended") say(wrong(code),...foreign(code)?[behind(room)]:[]);
  }
  /** The same proof for what follows by itself from an edit, and says nothing. Gives a function that tells
      whether it still holds, or nothing if there is no proof. */
  async function attest(room) {
    for(let turn=0;turn<3 && room===session && !room.over;turn++) {
      const look=looks, still=()=>look===looks && room===session && !room.over;
      const code=await granted(room,work=>proof(work,true)).then(()=>"",({message})=>message);
      // Somebody came back to the window meanwhile. That was asked before, so it is asked again.
      if(!still()) continue;
      if(!code) return still;
      if(foreign(code)) unproven();
      return null;
    }
    return null;
  }
  document.addEventListener("visibilitychange",()=>{ void vouch(); });
  const workOf=({id,actor,bound,journal})=>({room:id,actor,bound,generation:journal.generation,doubt:journal.page?.doubt});
  // Somebody may have signed in elsewhere while this window was in the background or the panel closed.
  window.addEventListener("focus",()=>{
    // First of all, and also if nothing is on the screen yet: what is still being asked was about before.
    looks++;
    if(!panel.open) return;
    veil?.cover();
    // It is covered before anybody has answered, also if nobody was refused or asked about it.
    // What the room has refused is covered by itself, and the document that was there before stays.
    const waits=screen(true);
    if(prompt) {
      prompt.unsure=true;
      change.hidden=veiled();
    }
    void identify();
    void veil?.look();
    if(locked()) {
      late=true;
      return void vouch();
    }
    // That look is the proof for all that a recovery copy shows.
    if(session?.branch) {
      void recheck();
      return void vouch();
    }
    const covers=!!masked || !!shrouded || waits, asked=session && (covers || prompt)?doubt(session):undefined;
    void recheck(asked);
    void lift(true,covers?asked:undefined);
    void vouch();
  });
  /** Whoever opens the panel again may be somebody else. What is not sent is only shown to its writer,
      and that has to be proven then, also if nobody was refused before. */
  const cover=()=>{
    lapse(true);
    unname();
    veil?.hide();
    vouching++;
    cells.veil();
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
    tidy();
    const mine=occupied;
    occupied=null;
    if(!mine) return;
    await mine.ready.catch(()=>{});
    mine.free?.();
    await mine.done;
  }
  /** Gives the lock up if nothing here needs it. */
  function rest(){ if(!opening && !retiring && (!session || session.over && kept)) void vacate(); }
  // Each opening has its number from the moment that somebody asked for it. `opened` is that of the document
  // that is there, and `going` has those that are not through.
  let begun=0, opened=0;
  const going=new Set(), superseded=()=>new Superseded();
  function begins() {
    const goal={n:++begun};
    goal.done=new Promise(go=>{ goal.end=go; });
    going.add(goal);
    return goal;
  }
  const after=goal=>[...going].find(({n})=>n>goal.n);
  /** Resolves when nothing that was asked for later is still on its way, and is true if it had to wait for that.
      If one of those is there, this one is not opened any more. */
  async function turnOf(goal) {
    for(let waited=false;;waited=true) {
      if(opened>goal.n) throw superseded();
      const next=after(goal);
      if(!next) return waited;
      await next.done;
    }
  }
  /** Opening a document, with all that is asked before it. It waits for a sign-out in another tab,
      and a sign-out waits for it. `goal` if it is a part of one that has begun. One that comes too late says
      nothing where another document is by now. */
  async function inside(fn,goal) {
    const whole=!goal;
    goal??=begins();
    opening++;
    let told=false;
    const slow=setTimeout(()=>{ told=true; say(tr("Another tab is signing out. Waiting for it…","تسجيل الخروج جارٍ في علامة تبويب أخرى. في الانتظار…")); },500);
    try {
      await occupy();
      clearTimeout(slow);
      if(told) say();
      return await fn(goal);
    } catch(error) {
      throw opened>goal.n?superseded():error;
    } finally {
      clearTimeout(slow);
      opening--;
      if(whole) {
        going.delete(goal);
        goal.end();
      }
      rest();
    }
  }
  // Every tab that has a document open shares a lock for it, from before it can write there. Whoever
  // ends the sharing needs that alone, from before the last look until the answer. The other tabs
  // hear of it and let go if they have nothing to lose. They write again only after they have got it
  // back and know that the sharing goes on: from the tab that asked, or else from the room. A tab
  // that is closed or breaks lets go too. They tell each other only which document and which attempt
  // it is, whether it came to nothing, and whether something was typed and not entered.
  const PEN="live-write-", claims=new Map(), joining=new Map(), sleep=ms=>new Promise(go=>setTimeout(go,ms));
  // What is known here of the attempts for a document, by their number: true if nothing was ended.
  const attempts=new Map();
  const tabsHear=globalThis.BroadcastChannel && new BroadcastChannel("maktab-live-stop");
  /** Resolves when this tab may write there. True if it had to wait: then somebody may have ended it. */
  function claim(id,ms) {
    if(claims.has(id)) return claims.get(id).ready;
    const mine={}, signal=ms && AbortSignal.timeout(ms);
    claims.set(id,mine);
    return mine.ready=new Promise((ready,fail)=>{
      // As with the other lock: a browser without them opens documents, and ends no sharing.
      if(!navigator.locks) return ready(false);
      const take=(waited,options)=>navigator.locks.request(PEN+id,{mode:"shared",...options},lock=>
        lock?new Promise(free=>{ mine.free=free; ready(waited); }):take(true,signal?{signal}:{}));
      (async()=>take(false,{ifAvailable:true}))().catch(()=>{
        if(claims.get(id)===mine) claims.delete(id);
        fail(Error(signal?.aborted?"stopping":"lock"));
      });
    });
  }
  function release(id) {
    const mine=claims.get(id);
    claims.delete(id);
    mine?.ready.then(()=>mine.free?.(),()=>{});
  }
  /** Whether the document that was closed here still has something that was not sent, or may have. */
  const left=()=>!kept || replies.size>0 || drafts().length>0;
  /** Lets go of every document that this tab neither has open nor opens, and has no work for. What is
      still being put away is in neither place yet, whatever is open here by now. */
  function tidy() {
    for(const id of [...claims.keys()]) if(!joining.has(id) && retiring?.id!==id && !(session?.id===id && (!session.over || left())) &&
      !holds().some(hold=>hold.room===id && stuck(hold).length)) release(id);
  }
  /** The same for a document that is open: nothing can be written in it until this tab has the lock.
      `still` is false once that is no longer for this one to do. */
  async function regain(id,still) {
    while(still()) try { return await claim(id); } catch { await sleep(1000); }
    return true;
  }
  const attempt=(id,nonce,known)=>{ if(!attempts.has(id)) attempts.set(id,new Map()); if(known || !attempts.get(id).has(nonce)) attempts.get(id).set(nonce,known); };
  function conclude(id,nonce) {
    attempts.get(id)?.delete(nonce);
    if(!attempts.get(id)?.size) attempts.delete(id);
  }
  /** Whether the document is still there, after others had the lock. If every attempt that was heard
      of came to nothing, nobody has to ask the room. Word of it can be a little later than the lock. */
  async function remains(room,still) {
    const {id}=room, known=()=>attempts.has(id) && [...attempts.get(id).values()].every(Boolean);
    for(let i=0;i<10 && still() && (!i || !known());i++) await sleep(100);
    if(!still() || !known() && !await standing(room,still,known)) return false;
    // This tab has the lock. Whoever wants it now has to ask again.
    if(still()) attempts.delete(id);
    return true;
  }
  /** Does this while no other tab of this browser can write in the document. `goesOn` tells of an
      error whether it is certain that the sharing was not ended. */
  async function alone(room,fn,goesOn) {
    if(!navigator.locks) throw Error("stopLocks");
    const {id}=room, gone=new AbortController(), nonce=crypto.randomUUID();
    let busy="", inside=false;
    const tell=kept=>{ if(kept) attempt(id,nonce,true); tabsHear?.postMessage({kind:"over",id,nonce,kept}); };
    const call=()=>tabsHear?.postMessage({kind:"pause",id,nonce});
    const hear=({data})=>{ if(data.kind==="busy" && data.nonce===nonce){ busy=data.entry?"stopEntryTabs":"stopTabs"; gone.abort(); } };
    tabsHear?.addEventListener("message",hear);
    attempt(id,nonce,false);
    release(id);
    const calling=setInterval(call,300), late=setTimeout(()=>gone.abort(),8000);
    const quit=()=>{ clearInterval(calling); clearTimeout(late); tabsHear?.removeEventListener("message",hear); };
    try {
      const got=navigator.locks.request(PEN+id,{signal:gone.signal},async()=>{
        inside=true;
        quit();
        let kept=false;
        // The others hear of it before they can have the lock back.
        try { return await fn(); } catch(error){ kept=goesOn(error); throw error; } finally { tell(kept); }
      });
      call();
      return await got;
    } catch(error) {
      if(!inside) tell(true);
      throw inside || !gone.signal.aborted?error:Error(busy || "stopHung");
    } finally {
      quit();
      // Another tab may have been about to do the same.
      const still=()=>room===session && !room.over;
      if(still() && await regain(id,still) && still() && !await remains(room,still) && still()) room.revoke();
      conclude(id,nonce);
    }
  }
  /** Whether the room is still there for whoever opened it here. Asked until somebody can tell, or
      it is `known` otherwise, and as long as it `still` matters. */
  async function standing(room,still=()=>true,known=()=>false) {
    for(let wait=1000;room===session && !room.over && still();wait=Math.min(wait*2,15000)) {
      if(known()) return true;
      try { return isOf(await roomInfo(room.id,room.bound),room); }
      catch({message:code}){ if(["401","403","404","412"].includes(code)) return false; }
      if(room!==session || room.over || !still()) break;
      say(tr("Checking whether this document is still shared. Nothing can be changed until that is known.","جارٍ التحقق مما إذا كانت مشاركة هذا المستند مستمرة. لا يمكن تغيير شيء حتى يُعرف ذلك."));
      await sleep(wait);
    }
    return false;
  }
  /** Whether this tab would lose something if the sharing of that document ended now. "entry" if it
      was typed and is not in the document yet. */
  function loses(id) {
    if(retiring?.id===id || holds().some(hold=>hold.room===id && stuck(hold).length)) return true;
    if(session?.id!==id) return false;
    if(session.over) return left();
    if(shown?.pending()) return "entry";
    return !!(session.unsaved || session.outbox.length || session.withheld.length || replies.size || cells.waiting() || cells.refused() ||
      drafts().some(field=>comments.contains(field)));
  }
  /** Another tab wants to end the sharing. It may ask again while the one before is not settled here.
      Only the last time counts: whatever an earlier one still hears says nothing any more. */
  async function pause({id,nonce}) {
    if(!claims.has(id) && session?.id!==id) return;
    attempt(id,nonce,false);
    // One that is still waiting or being opened is asked again in a moment.
    if(!claims.get(id)?.free || joining.has(id)) return;
    const room=session, open=room?.id===id && !room.over;
    if(open && (leaving || stopping)) return;
    // What somebody is writing stays as it is, and is for them to finish.
    const why=loses(id);
    if(why) return tabsHear.postMessage({kind:"busy",nonce,entry:why==="entry"});
    const before=open && quiet()?pausing:null, at=before?before.at:document.activeElement;
    if(open && !before && panel.contains(at)) {
      at.blur();
      // That may have entered something, which is not sent yet.
      const late=loses(id);
      if(late) {
        giveBack(at);
        return tabsHear.postMessage({kind:"busy",nonce,entry:late==="entry"});
      }
    }
    const mine=open?pausing={room,at:at && panel.contains(at)?at:null}:null;
    release(id);
    if(!open) return conclude(id,nonce);
    const still=()=>pausing===mine && quiet();
    hush();
    say(wrong("stopping"));
    try {
      const waited=await regain(id,still);
      // What came of the time before may not be known yet.
      const there=!still() || !waited && !before || await remains(room,still);
      if(still()) { if(there) say(); else room.revoke(); }
    } finally {
      if(pausing===mine) {
        pausing=null;
        hush();
        if(room===session) giveBack(mine.at);
      }
    }
  }
  tabsHear?.addEventListener("message",({data:{kind,id,nonce,kept}})=>{
    if(kind==="pause") return void pause({id,nonce});
    if(kind!=="over" || !attempts.get(id)?.has(nonce)) return;
    // Only who waits for the lock, or for what came of it, has a use for it.
    if(kept && claims.get(id)?.free && !quiet() && !stopping) conclude(id,nonce); else attempt(id,nonce,kept);
  });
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
  /** Asks the room who is here. If it refuses the very account that has written here before, all that this
      account has left on the device goes, and `left` in the error says so. That is only what was there when
      the room was asked, and only if it says the same once more: the answer may be older than a new grant. */
  const entered=id=>{
    const seen=noted(id);
    return roomInfo(id).catch(async error=>{
      const same=async()=>roomInfo(id,error.actor).then(()=>false,({message,actor})=>message==="403" && actor===error.actor);
      if(error.message==="403" && error.actor && await clearRevoked(id,error.actor,seen,same)) error.left=true;
      throw error;
    });
  };
  const join=async(id,info,before,part)=>{
    joining.set(id,(joining.get(id)??0)+1);
    try { return await inside(goal=>enterRoom(goal,id,info,before),part); }
    finally {
      const more=joining.get(id)-1;
      if(more) joining.set(id,more); else { joining.delete(id); attempts.delete(id); }
      // It may not have opened, and the one before may be closed.
      tidy();
    }
  };
  async function enterRoom(goal,id,info,before) {
    let store;
    // What is gone is gone, also if this is not the opening that gets to say so.
    const refresh=(info,current)=>edits(info.role) || info.waiting?provision(id,info,current).then(made=>{
      if(made.stale) {
        made.stale=false;
        if(current) outlived=id; else gone=id;
      }
      return made;
    }):projectionJournal(id,info,current);
    for(;;) {
      // What was known before another one came to nothing is old.
      if(await turnOf(goal)) info=before=undefined;
      // Only for what is said and shown when somebody else signs in later.
      before??=whoami();
      let told=false;
      const slow=setTimeout(()=>{ told=true; say(wrong("stopping")); },500);
      // What was known about it before the other tab was done is old.
      try { if(await claim(id,75000)) info=undefined; } finally { clearTimeout(slow); }
      if(told) say();
      info??=await entered(id);
      const {role,waiting,bound}=info;
      try { store=await refresh(info); }
      catch(error) {
        if(["401","403"].includes(error.message)) throw error;
        throw Error("journal");
      }
      // Whoever only reads or comments gets no key that could tell. Their role does, asked for anew: a
      // server that has no place left just now says so, and then the work still has its time.
      if(!edits(role) && !waiting && bound && await clearEnded(id,bound,async()=>{
        const now=await roomInfo(id,bound);
        return now.bound===bound && !edits(now.role) && now.waiting===false;
      })) gone=id;
      // Nothing is waited for from here until this document has taken the place of the one before.
      if(opened<goal.n && !after(goal)) break;
      store.close?.();
      info=before=undefined;
    }
    opened=goal.n;
    outlived=gone===id?id:null;
    if(outlived) gone=null;
    handOver(store.page);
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
    content.replaceChildren(el("p",tr("Opening…","جارٍ الفتح…")));
    state("pending");
    await session.start(info);
    if(mine!==session) throw superseded();
  }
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
  /** What is on the screen stays there to be read. The way back first asks who is signed in, and
      the words stay until it is open. */
  function again(id,...words) {
    let busy=false;
    say(...words,signin,action(tr("Open the document again","فتح المستند من جديد"),async()=>{
      if(busy || locked()) return;
      busy=true;
      try {
        await inside(async goal=>{
          if(await whoami()===null) throw Error("401");
          await join(id,undefined,undefined,goal);
        });
      } catch(error) {
        if(error instanceof Superseded) return;
        if(error.message==="401") signed(false);
        again(id,...why(error));
      } finally { busy=false; }
    }));
  }
  /** What was typed for the discussion and not sent. The words that a suggestion starts with are not. */
  const drafts=()=>[fresh,...[...entries.values()].map(answerOf)].filter(field=>field.value.trim()).concat(suggesting()?[change]:[]);
  window.addEventListener("online",()=>{
    session?.wake();
    // Nobody could tell before who is here.
    if(panel.open && !session?.branch) void lift(true);
  });
  // Edits wait on this device and come back. What only this page has does not.
  window.addEventListener("beforeunload",event=>{ if(!kept || retiring || session && !session.over && (session.unsaved || shown?.pending() || cells.waiting()) || holding() || drafts().length || replies.size){ event.preventDefault(); event.returnValue=true; } });

  // ---- Signing out ----
  /** Why signing out has to wait, or nothing. An edit that was not sent would be left behind. */
  function blocked() {
    if(opening) return "opening";
    if(retiring) return "409";
    if(!kept) return "copy";
    if(!session || session.over) return;
    // What nobody here can decide about stays in the tab, behind its count.
    if(session.known?writer?.refused.size || session.withheld.length:session.sendable().length) return "copy";
    if(shown?.pending()) return "entry";
    if(session.unsaved || session.outbox.length || cells.waiting()) return "unsent";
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
      // Until the device or this page has all of it, the tab is not closed without a word and keeps its
      // hold of the document. Nor does anybody sign out from here in another way.
      retiring=room;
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
        retiring=null;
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
    taking=true;
    content.inert=false;
    try { shown.enter(); }
    finally { taking=false; hush(); }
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
  /** What would be lost with the access to the open document, or nothing. */
  function unfinished() {
    if(quiet()) return "stopping";
    if(retiring) return "409";
    if(stuck(writer).length) return "stopCopy";
    if(shown?.pending()) return "stopEntry";
    if(cells.waiting()) return "409";
    // Stopping ends what this device still has.
    if(cells.refused()) return "stopRefused";
    if(replies.size || drafts().some(field=>comments.contains(field))) return "stopDraft";
    if(holds().some(hold=>hold!==writer && hold.room===session.id && stuck(hold).length)) return "stopOther";
  }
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
    // There is nothing to put aside if the room has all of it and only has to settle it.
    if(why==="unsent" && (room.unsaved || room.outbox.length)) {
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
        try { await join(back); }
        catch(error) { if(error instanceof Superseded) return; /* Otherwise it is said below, with the way back. */ }
        if(session===room) again(back,words); else say(words);
      };
    }
    clearTimeout(waiting);
    session=shown=last=company=paused=null;
    known={at:0};
    marked=[];
    handOver(null);
    bare();
    shelve();
    if(room) history.replaceState(null,"",location.pathname+location.search);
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
  const originalUploads=async()=>{
    const response=await request("/v1/live");
    if(!response.ok) throw Error(String(response.status));
    return offered({...await response.json(),sitting:response.headers.get("live-session")??""});
  };
  /** Two accounts can have one subject, so an offer is also about the sign-in that it was made to: see `signedAs`.
      A server that gives it no name cannot say whether the one who agreed is still here. So it gets no originals. */
  function offered(account) {
    const {subject,sitting="",originalUploadFormats:allowed}=account??{};
    if(typeof subject!=="string" || !subject.trim() || !sitting || !Array.isArray(allowed) || !allowed.length ||
      allowed.length>nativeExtensions.length || new Set(allowed).size!==allowed.length ||
      !allowed.every(ext=>nativeExtensions.includes(ext))) return null;
    return {subject,sitting,allowed};
  }
  async function prepareOriginal({bytes,ending},offer) {
    if(!bytes || !nativeExtensions.includes(ending)) throw Error("unsupported");
    if(!offer?.allowed.includes(ending)) throw Error("noOriginal");
    return nativeSource(bytes,ending).catch(error=>{
      if(error.message==="too_large") throw Error("413");
      throw error;
    });
  }
  async function shareVisible(found,goal) {
    let made;
    if(found.nodes) made=found;
    else try { made=await read(found.bytes,found.ending); }
    catch(error){ throw Error(error.message==="budget_exceeded"?"413":"unsupported"); }
    const {threads,...visible}=made;
    await join((await api("/v1/live",visible)).id,undefined,undefined,goal);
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
    let offer, loading=false;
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
    // Passive discovery can fail closed. Retry on returning from sign-in in another tab.
    async function discover() {
      if(!start.isConnected) return window.removeEventListener("focus",discover);
      if(loading || leaving || !panel.open) return;
      loading=true;
      let account, look;
      do {
        look=looks;
        const who=signedAs();
        met={look,who};
        account=await who;
      // The window got the focus meanwhile, and somebody else may be here with it.
      } while(look!==looks && start.isConnected && panel.open && !leaving);
      const out=account.subject===null;
      loading=false;
      if(!start.isConnected || !panel.open || leaving) return;
      // Consent stays with the account and the sign-in that gave it, also when this asks again.
      if(!offer || out || "sitting" in account && (account.subject!==offer.subject || account.sitting!==offer.sitting)) showOffer(offered(account));
      if(!out && !account.subject) return;
      // What was said about the account before is no longer true.
      if(signedIn===out) say();
      signed(!out);
    }
    const sharing=fn=>run(()=>inside(fn),look=>met?.look===look?met.who:null);
    const share=source=>sharing(async goal=>{
      const requested=original.checked, expected=offer;
      const found=await source();
      if(!found) return;
      if(!requested) return shareVisible(found,goal);
      const upload=await prepareOriginal(found,expected);
      // Recheck consent and the complete offer after reading the file. Only passive discovery
      // swallows request errors. A failed upload check must still prompt sign-in or retry.
      let fresh, look;
      do {
        look=looks;
        fresh=await originalUploads().catch(error=>{
          if(error.message==="401" && expected===offer) showOffer(null);
          throw error;
        });
      // The answer was about whoever was here before the window got the focus.
      } while(look!==looks);
      if(!panel.open || !start.isConnected || !original.checked || expected!==offer) throw Error("noOriginal");
      if(!fresh || fresh.subject!==expected.subject || fresh.sitting!==expected.sitting || fresh.allowed.length!==expected.allowed.length ||
        !expected.allowed.every(ext=>fresh.allowed.includes(ext))) {
        showOffer(fresh);
        throw Error(fresh?"offerChanged":"noOriginal");
      }
      // Somebody else can come after that answer as well. The server takes it only for the sign-in that agreed.
      const res=await fetch("/v1/live",{...upload,headers:{...upload.headers,"live-session":expected.sitting},credentials:"same-origin",cache:"no-store",redirect:"error"});
      if(res.status===401) showOffer(null);
      if(res.status===412) {
        showOffer(null);
        void discover();
        throw Error("offerChanged");
      }
      if(!res.ok) throw Error(String(res.status));
      await join((await res.json()).id,undefined,undefined,goal);
    });
    title.textContent=label();
    localDownloads(app);
    file.type="file";
    file.accept=".docx,.xlsx,.pptx,.vsdx,.pdf,.csv,.tsv,.txt,.md,.odt,.ods,.odp,.odg,.svg,.drawio,.mktb,.json";
    file.onchange=share(async()=>{
      const [chosen]=file.files;
      file.value=""; // Selecting the same file after a refusal must fire change again.
      return chosen && {bytes:new Uint8Array(await chosen.arrayBuffer()),ending:chosen.name.split(".").at(-1).toLowerCase()};
    });
    pick.append(file);
    content.replaceChildren(start);
    start.append(
      el("p",tr("The text, cells, shapes and notes of the whole document are shared. Everybody who may edit can also see its history.",
        "تتم مشاركة نصوص المستند كله وخلاياه وأشكاله وملاحظاته. يمكن لكل من يحق له التعديل عرض سجله أيضًا.")),
      notice,
      ...globalThis.maktabLocalCopy?[action(tr("Share the open document","مشاركة المستند المفتوح"),share(current))]:[],
      pick,...["nosos","jadawel","shara2e7","rosoom"].includes(app)?[action(tr("Start an empty one","بدء مستند فارغ"),sharing(goal=>shareVisible(blank(app),goal)))]:[],signin,companyRow=companyLogin());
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
  if(link) {
    // The secret must not stay in the address or in the history.
    history.replaceState(null,"","/");
    show();
    title.textContent=label();
    const pass=input(tr("Passcode, if you were given one","رمز المرور إن أُعطيت واحدًا"),"password");
    content.append(pass,action(tr("Open the shared document","فتح المستند المشترك"),run(()=>inside(async goal=>{
      const {id,offered:more}=await api("/s/"+link[1],{password:pass.value});
      pass.value="";
      await join(id,undefined,undefined,goal);
      if(more) say(more==="editor"?tr("To edit, sign in and open the link again.","للتعديل، سجّل الدخول ثم افتح الرابط من جديد."):
        tr("To comment, sign in and open the link again.","للتعليق، سجّل الدخول ثم افتح الرابط من جديد."),signin);
    }))));
  } else if(invited) {
    show();
    title.textContent=label();
    const enter=run(tried=>inside(async goal=>{
      // Nothing is asked while another tab signs out. Each try has its own answer.
      const id=invited[1], asker=tried.who=signedAs(), before=asker.then(({subject})=>subject);
      let store, pending=false;
      try {
        store=await previous(id);
        pending=await store?.hasPending();
      } catch { /* Unavailable storage must not hide the room's access response. */ }
      const recoverLogin=()=>{
        if(opened>goal.n) throw superseded();
        say(tr("Sign in to recover your edits","سجّل الدخول لاسترداد تعديلاتك"),signin);
      };
      // The room also returns 403 for anonymous requests. Check for an expired cookie first.
      let info;
      try {
        if(pending && await before===null) return recoverLogin();
        info=await entered(id);
      }
      catch(error) {
        if(opened>goal.n) throw superseded();
        if(error.message==="401" && pending) return recoverLogin();
        // It is a revocation only if the answer names whoever wrote these rows. Otherwise it may
        // be about somebody else, or about nobody who is signed in.
        if(pending && !error.left && ["403","404"].includes(error.message) && await whoami()===null) return recoverLogin();
        throw error;
      }
      finally { store?.close(); }
      await join(id,info,before,goal);
    }));
    content.append(action(tr("Try again","إعادة المحاولة"),enter));
    enter();
  } else open();
}
