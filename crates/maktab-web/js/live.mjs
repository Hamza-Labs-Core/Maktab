// The panel of a shared document. The launcher asks for it when somebody shares a document or
// opens a shared one, so the cold start carries nothing of it.
import { cellPlace } from "./live-document.mjs";
import { Session, edits } from "./live-session.mjs";
import { previous, provision, projectionJournal } from "./live-journal.mjs";
import { blank, read, formats, exportFile, convertLocal, nativeSource, nativeFormats, exportNative } from "./live-files.mjs";
import { openAccess } from "./live-access.mjs";
import { openCompany, openOrganizations } from "./live-company.mjs";
import { conflicts } from "./live-conflicts.mjs";
import { openHistory } from "./live-history.mjs";
import { inbox, mentionable, said } from "./live-mentions.mjs";
import { ICONS, icon, picture, press, toast } from "./live-tools.mjs";
import { action, arrange, cellName, color, el, input, reword, tr, view } from "./live-view.mjs";

const request=(path,body)=>fetch(path,{method:body?"POST":"GET",headers:{"content-type":"application/json"},
  body:body?JSON.stringify(body):undefined,credentials:"same-origin",cache:"no-store",redirect:"error"});
/** Refusals that say more than their number. */
const WORDED={issuer:"issuer",mfa:"mfa",secret:"secret"};
async function api(path,body) {
  const response=await request(path,body);
  if(!response.ok) {
    const {error:reason,field}=await response.json().catch(()=>null)??{};
    throw Object.assign(Error(Object.hasOwn(WORDED,reason)?WORDED[reason]:String(response.status)),{reason,field});
  }
  return response.json();
}
const once=fn=>{ let running; return ()=>running??=fn().catch(error=>{ running=undefined; throw error; }); };
const STATUS={saved:["Saved","تم الحفظ"],local:["Saved on this device","تم الحفظ على هذا الجهاز"],offline:["Offline","غير متصل"],
  revoked:["No longer shared","لم تعد المشاركة متاحة"],conflict:["Not saved","لم يتم الحفظ"],pending:["Saving…","جارٍ الحفظ…"]};
const WRONG={
  journal:["Local storage failed. Save a separate copy before closing this tab.","تعذّر الحفظ على هذا الجهاز. احفظ نسخة مستقلة قبل إغلاق علامة التبويب."],
  loss:["Some changes cannot be preserved. Save a copy without history instead.","يتعذّر الاحتفاظ ببعض التغييرات. احفظ نسخة بدون سجلّ."],
  unsafe:["The editor refused this export. For a protected PDF, save the notes as XFDF.","رفض المحرّر التصدير. احفظ ملاحظات ملف PDF المحمي بصيغة XFDF."],
  integrity:["The original file could not be verified.","تعذّر التحقق من الملف الأصلي."],
  outdated:["This original was shared before hidden formulas were protected, so it can no longer be saved. Save a copy without history instead. The shared document and that copy may still contain those formulas.",
    "شورك هذا الملف الأصلي قبل حماية الصيغ المخفية، فلم يعد حفظه ممكنًا. احفظ نسخة بدون سجلّ بدلًا منه. قد يظل المستند المشترك وتلك النسخة محتويين على تلك الصيغ."],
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
  hidden:["This workbook hides a formula that has no saved result. Nothing was uploaded. Open the workbook, save it again and retry.",
    "يخفي هذا المصنف صيغة ليست لها نتيجة محفوظة. لم يُرفع أي شيء. افتح المصنف واحفظه من جديد ثم أعد المحاولة."],
  unclear:["This workbook does not say clearly which formulas it hides. Nothing was uploaded. Open the workbook, save it again and retry.",
    "لا يوضح هذا المصنف أي الصيغ يخفيها. لم يُرفع أي شيء. افتح المصنف واحفظه من جديد ثم أعد المحاولة."],
  unsupported:["This kind of file cannot be shared yet.","لا يمكن مشاركة هذا النوع من الملفات بعد."],
  noOriginal:["The original file cannot be shared here. Nothing was uploaded.","لا يمكن مشاركة الملف الأصلي هنا. لم يُرفع أي شيء."],
  offerChanged:["Your account or sharing options changed. Nothing was uploaded. Review the options and try again.",
    "تغيّر حسابك أو تغيّرت خيارات المشاركة. لم يُرفع أي شيء. راجع الخيارات وأعد المحاولة."],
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
  headTools.setAttribute("aria-label",tr("Document tools","أدوات المستند"));
  head.append(title,status,headTools,action(tr("Close","إغلاق"),()=>panel.close()));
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
  const selectTab=choices(tabs,"tab",tab=>{
    for(const pane of panes) pane.hidden=pane.id!==tab.getAttribute("aria-controls");
  });
  const details=el("div",null,"live-room-details"), access=el("p"), self=el("p"), stopArea=el("section"), revoke=el("section");
  details.append(el("h3"),access,el("p",historyNotice(),"live-disclosure"));
  peoplePane.append(el("h3",tr("In this room","في هذه الغرفة")),self,people,revoke);
  invitePane.append(admin);
  panel.append(head,message,content,side);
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
  const signin=el("a",tr("Sign in","تسجيل الدخول"));
  // In a tab of its own: this one may hold a document that is not saved.
  Object.assign(signin,{href:"/v1/live/login",target:"_blank",rel:"noopener"});
  let session, shown, last, kept=true, marked=[], waiting, card;

  const say=(words,...more)=>message.replaceChildren(...words?[words]:[],...more.flatMap(part=>[" ",part]));
  const run=fn=>async()=>{
    try { say(); await fn(); }
    catch(error) {
      if(error.name==="AbortError") return;
      const {message:code}=error;
      say(tr(...WRONG[code]??["That did not work. Try again.","تعذّر إكمال الطلب. أعد المحاولة."]),...code==="401"?[signin]:[]);
      // An owner can only invite an account that they can name.
      if(code==="403") api("/v1/live").then(({subject})=>message.append(" ",tr("Your account ID: ","معرّف حسابك: "),el("code",subject)),()=>message.append(" ",signin));
    }
  };
  // The same for what stands in a window over the panel, where the line above is covered.
  const runTool=fn=>async()=>{
    try { await fn(); }
    catch(error) { if(error.name!=="AbortError") toast(panel,tr(...error.message==="404"?["This is not available for this document.","هذا غير متاح لهذا المستند."]:
      WRONG[error.message]??["That did not work. Try again.","تعذّر إكمال الطلب. أعد المحاولة."])); }
  };
  const ctx={
    get session(){ return session; },
    get shown(){ return shown; },
    view:()=>last=session.view??last,
    node:id=>ctx.view()?.get(id),
    edits:()=>edits(session.role) && !!session.model && !session.frozen,
    look(anchor){ session.look(anchor); shown?.looked?.(); about(); cells.draw(); },
    write(change) {
      try { return session.edit(change); }
      catch(error){ say(tr(...WRONG[error.message]??WRONG.invalid)); return false; }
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
  mentionTool.append(badge);
  badge.hidden=true;
  function equip() {
    const has=!!session?.role && !session.frozen && session.history!==undefined;
    arrange(headTools,has?[...session.history?[historyTool]:[],...session.account?[mentionTool]:[],
      ...company?.admin?[companyTool]:[],...session.role==="owner"?[accessTool]:[]]:[]);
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
    kept=false;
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
    kept=true;
    if(value==="revoked") say();
    else say(tr(...WRONG[reason]??["Your last changes could not be merged.","تعذّر دمج تغييراتك الأخيرة."]));
  }
  function recover(branch) {
    const owner=session, {branchId,entries,reason}=branch;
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
    const desc=el("p",tr("Your edits conflict with the shared version. The original will stay unchanged.",
      "تتعارض تعديلاتك مع النسخة المشتركة. ستبقى النسخة الأصلية دون تغيير."),"recovery-desc");
    const diff=el("div",null,"recovery-diff"), preview=el("span"), marker=el("span","+","diff-marker");
    marker.setAttribute("aria-hidden","true");
    preview.dir="auto";
    preview.textContent=branch.preview || tr("Unsent changes: ","تغييرات لم تُرسل: ")+entries.length;
    diff.append(marker,preview);
    const actions=el("div",null,"recovery-actions"), buttons=el("div",null,"recovery-btns");
    const meta=el("span",new Date(branch.createdAt).toLocaleString(document.documentElement.lang),"recovery-meta");
    const result=el("output");
    result.setAttribute("role","status");
    result.setAttribute("aria-live","polite");
    const report=(state,words)=>{ result.dataset.state=state; result.textContent=words; };
    if(branch.unsealed || reason==="journal") report("error",tr(...WRONG.journal));
    else if(branch.localOnly) report("warning",tr("Kept on this device only. Save a separate copy.","حُفظت على هذا الجهاز فقط. احفظ نسخة مستقلة."));
    else if(reason==="budget_exceeded") report("warning",tr(...WRONG.budget_exceeded));
    else report("warning",branch.due?tr("This copy is over 30 days old. Save it now.","مرّ أكثر من ٣٠ يومًا على هذه النسخة. احفظها الآن."):
      tr("Sign in with the same account on this device to reopen this copy.","سجّل الدخول بالحساب نفسه على هذا الجهاز لإعادة فتح هذه النسخة."));
    const offered=tr("Download offered","التنزيل متاح");
    let busy=false;
    const attempt=fn=>async()=>{
      if(busy || owner.branch!==branch) return;
      busy=true;
      try { await fn(); }
      catch(error) { report("error",error.name==="AbortError"?offered:tr("Could not verify the copy. Try again.","تعذّر التحقق من النسخة. أعد المحاولة.")); }
      finally { busy=false; }
    };
    async function finish(saved) {
      if(owner.branch!==branch) return;
      await owner.clearBranch(branchId);
      kept=true;
      region.remove();
      head.querySelector("button").focus();
      if(saved) {
        status.dataset.state="saved";
        status.textContent=tr("Copy saved","تم حفظ النسخة");
      }
      owner.dispose();
      await join(owner.id);
    }
    const confirmCopy=action(tr("I have the copy","لديّ النسخة"),attempt(()=>finish(true)));
    const save=action(tr("Save a separate copy","حفظ نسخة مستقلة"),attempt(async()=>{
      const verified=await keep("json",{branch});
      if(verified) return finish(true);
      report("warning",offered);
      buttons.append(confirmCopy);
      confirmCopy.focus();
    }));
    const open=action(tr("Open recovery copy","فتح نسخة الاسترداد"),attempt(async()=>{
      owner.openBranch();
      open.replaceWith(save);
      save.focus();
    }));
    for(const button of [open,save]) button.className="btn btn-primary";
    const discard=action(tr("Discard","تجاهل"),()=>{
      if(busy) return;
      const dialog=el("dialog",null,"recovery-confirm"), question=el("h3",tr("Discard these edits?","هل تريد تجاهل هذه التعديلات؟"));
      question.id="recovery-question";
      dialog.setAttribute("aria-labelledby",question.id);
      dialog.append(question,action(tr("Cancel","إلغاء"),()=>dialog.close()),action(discard.textContent,attempt(async()=>{
        dialog.close();
        await finish(false);
      })));
      dialog.onclose=()=>{ dialog.remove(); if(discard.isConnected) discard.focus(); };
      region.append(dialog);
      dialog.showModal();
    });
    if(!shown) content.replaceChildren();
    buttons.append(discard,shown?save:open);
    actions.append(meta,buttons);
    region.append(top,desc,diff,actions,result);
    content.before(region);
    say();
    (shown?save:open).focus();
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
  suggest.onchange=()=>{ change.hidden=!suggest.checked; if(suggest.checked) change.value=quote(session.at); };
  const send=run(async()=>{
    const {at}=session, text=fresh.value.trim();
    if(!at || !text) return fresh.focus();
    await session.note({kind:"comment",anchor:at,text,...suggest.checked && {suggestion:change.value}});
    fresh.value=change.value="";
    change.hidden=!(suggest.checked=false);
  });
  const add=action(tr("Comment","تعليق"),send);
  fresh.onkeydown=event=>{ if(event.key==="Enter" && !event.isComposing) send(); };
  const freshBox=mentionable(fresh,reachable);
  function about() {
    const at=session.at, node=at && ctx.node(at.target);
    place.textContent=node?tr("About: ","حول: ")+quote(at):tr("Select something to comment on it.","حدّد شيئًا للتعليق عليه.");
    // Other words need words that they can stand in for.
    const words=!!node && at.end>at.start;
    choice.hidden=!words;
    if(!words) change.hidden=!(suggest.checked=false);
  }
  /** What one keeps while it is there: somebody may be writing the reply or pressing a button. */
  function thread(id) {
    const reply=input(tr("Write a reply","اكتب ردًا")), answer=run(async()=>{ const text=reply.value.trim(); if(!text) return; reply.value=""; await session.note({kind:"reply",thread:id,text}); });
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
    reword(jump,detached?tr("Its text is gone","حُذف نصّه"):quote(anchor).slice(0,60)||tr("Go there","الانتقال إليه"));
    jump.disabled=detached;
    for(const {id,text,actor} of [{...item,actor:""},...item.replies]) if(!lines.has(id)) lines.set(id,words(text,actor && actor.slice(0,6)+" · "));
    reword(settle,resolved?tr("Reopen","إعادة الفتح"):tr("Resolve","حلّ"));
    arrange(node,[el("strong",item.actor.slice(0,6)),jump,lines.get(item.id),
      ...suggestion===undefined?[]:[el("p",(suggestion?tr("Suggested: ","المقترح: ")+suggestion:tr("Suggested: delete it","المقترح: حذفه"))+(item.accepted?" · "+tr("accepted","قُبل"):""),"live-suggestion")],
      ...item.replies.map(({id})=>lines.get(id)),
      ...may?[reply,answer]:[],
      ...may && suggestion!==undefined && !resolved && !detached && !item.beside && ctx.edits()?[accept]:[],
      ...may && (ctx.edits() || item.actor===session.actor)?[settle]:[]]);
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
    arrange(comments,[heading,...session.role==="viewer"?[]:[place,freshBox,choice,change,add],...now]);
  }

  // ---- Who may do what ----
  /** A copy as a file. True if it is known to be there. */
  async function keep(ext="json",{profile="preserve",branch}={}) {
    const room=session, {rev,role,id}=room, current=ctx.view(), native=nativeFormats[room.app]===ext;
    const suggestedName="shared-"+room.app+"."+ext;
    const frontier=()=>native && room.model?.stamp().frontier.join(",");
    const pinned=frontier();
    const check=()=>{
      if(session!==room || room.rev!==rev || room.role!==role || (branch?room.branch!==branch:room.frozen) ||
        (native && (room.over || pinned!==frontier()))) throw Error("409");
    };
    const fileHandle=await window.showSaveFilePicker?.({suggestedName});
    check();
    let text=native?await exportNative(current,ext,{profile,source:()=>request("/v1/live/"+id+"/source")}):
      current && exportFile(current,room.threads,ext,profile);
    check();
    if(branch) {
      // A pending comment or an update that could not be replayed is absent from the projection.
      const pending=branch.entries.filter(item=>item.note || !item.fresh || !current).map(({note,op})=>note??JSON.parse(new TextDecoder().decode(op.intent)));
      if(pending.length || !text) {
        const copy=text?JSON.parse(new TextDecoder().decode(text)):{app:room.app};
        text=new TextEncoder().encode(JSON.stringify({...copy,pending}));
      }
    }
    if(!fileHandle) {
      const link=el("a");
      Object.assign(link,{href:URL.createObjectURL(new Blob([text])),download:suggestedName});
      link.click();
      setTimeout(()=>URL.revokeObjectURL(link.href),60000);
      return false;
    }
    const file=await fileHandle.createWritable();
    await file.write(text);
    await file.close();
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
      if(app==="jadawel") risk.textContent+=" "+tr("A document that was shared with an older version of Maktab may still show formulas that its sheets hide, and any copy of it may contain them.",
        "قد يظل المستند الذي شورك بإصدار أقدم من مكتب يُظهر صيغًا تخفيها أوراقه، وقد تحتوي عليها أي نسخة منه.");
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
      if(value==="saved"){ if(!known.told){ known.told=true; calls.refresh(); } cells.soon(); }
    },
    people:present,
    role() {
      title.textContent={nosos:"Nosos",jadawel:"Jadawel",shara2e7:"Shara2e7",rosoom:"Rosoom",wathaeq:"Wathaeq"}[session.app];
      say(session.waiting?tr("100 people are editing. You can watch until a place opens.","يحرّر ١٠٠ شخص الآن. يمكنك المشاهدة حتى يتاح مكان."):"");
      if(shown){ shown.role(); shown.sourceRole?.(); discuss(); }
      describeRoom();
      manage();
      equip();
      cells.draw();
    },
    refused({note,status}) {
      if(note.text && !fresh.value) fresh.value=note.text;
      say(tr(...status===409?["The text changed meanwhile. Select it again.","تغيّر النص في هذه الأثناء. حدّده من جديد."]:["This comment was not accepted.","لم يُقبل هذا التعليق."]));
    },
    mention:()=>void calls.refresh(),
    conflicts:()=>void cells.refresh(),
    policy() {
      equip();
      if(!session.history) past?.close();
    },
    unsent:({count})=>say(tr(count+" changes were not sent: you can no longer edit this document.","لم يُرسل "+count+" من التغييرات: لم يعد بإمكانك تعديل هذا المستند.")),
  };
  async function join(id,info) {
    info??=await api("/v1/live/"+id+"/room");
    let store;
    const refresh=({role,waiting,actor},current)=>edits(role) || waiting?provision(id,actor,current):projectionJournal();
    try { store=await refresh(info); }
    catch(error) {
      if(["401","403"].includes(error.message)) throw error;
      say(tr(...WRONG.journal)); return;
    }
    shown=last=null;
    known={at:0};
    // Only who belongs to an organization has one, and only its admins may read its log.
    company=null;
    api("/v1/live/organization").then(found=>{ company=found.handle?found:null; equip(); }).catch(()=>{});
    session=new Session({id,journal:store,refresh,load,request,emit:event=>heard[event.kind](event),
      open:(path,protocol)=>new WebSocket(location.origin.replace(/^http/,"ws")+path,protocol),later:(fn,ms)=>setTimeout(fn,ms)});
    // The id alone opens nothing. It brings this tab back here after a reload.
    history.replaceState(null,"","#live/"+id);
    content.replaceChildren(el("p",tr("Opening…","جارٍ الفتح…")));
    state("pending");
    await session.start(info);
  }
  window.addEventListener("online",()=>session?.wake());
  window.addEventListener("beforeunload",event=>{ if(session?.unsaved && !session.over || !kept){ event.preventDefault(); event.returnValue=true; } });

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
  async function originalUploads() {
    const {subject,originalUploadFormats:allowed}=await api("/v1/live")??{};
    if(typeof subject!=="string" || !subject.trim() || !Array.isArray(allowed) || !allowed.length ||
      allowed.length>nativeExtensions.length || new Set(allowed).size!==allowed.length ||
      !allowed.every(ext=>nativeExtensions.includes(ext))) return null;
    return {subject,allowed};
  }
  async function prepareOriginal({bytes,ending},offer) {
    if(!bytes || !nativeExtensions.includes(ending)) throw Error("unsupported");
    if(!offer?.allowed.includes(ending)) throw Error("noOriginal");
    return nativeSource(bytes,ending).catch(error=>{
      if(error.message==="too_large") throw Error("413");
      throw error;
    });
  }
  async function shareVisible(found) {
    let made;
    if(found.nodes) made=found;
    else try { made=await read(found.bytes,found.ending); }
    catch(error){ throw Error({budget_exceeded:"413",hidden:"hidden",unclear:"unclear"}[error.message]??"unsupported"); }
    const {threads,...visible}=made;
    await join((await api("/v1/live",visible)).id);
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
    downloads.append(el("p",tr("Another format keeps visible content only. Hidden formulas become their results, and formatting, notes and comments may be lost. The format that the open file already has gives the whole file, including its hidden formulas.",
      "تحتفظ الصيغة المختلفة بالمحتوى الظاهر فقط، فتحل النتائج محل الصيغ المخفية، وقد يُفقد التنسيق والملاحظات والتعليقات. أما صيغة الملف المفتوح نفسها فتعطي الملف كاملًا، بما فيه صيغه المخفية.")),output,save);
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
      review.replaceChildren(original,tr("Share the original file with editors, including hidden formulas, deleted revisions, speaker notes and properties.",
        "مشاركة الملف الأصلي مع المحررين، بما فيه الصيغ المخفية والمراجعات المحذوفة وملاحظات المتحدث والخصائص."));
      if(offer.allowed.length<nativeExtensions.length) review.append(" ("+offer.allowed.join(", ").toUpperCase()+")");
      if(!review.isConnected) notice.after(review);
    }
    // Passive discovery can fail closed. Retry on returning from sign-in in another tab.
    async function discover() {
      if(loading || offer || !panel.open || !start.isConnected) return;
      loading=true;
      const found=await originalUploads().catch(()=>null);
      loading=false;
      if(start.isConnected && panel.open) showOffer(found);
    }
    const share=source=>run(async()=>{
      const requested=original.checked, expected=offer;
      const found=await source();
      if(!found) return;
      if(!requested) return shareVisible(found);
      const upload=await prepareOriginal(found,expected);
      // Recheck consent and the complete offer after reading the file. Only passive discovery
      // swallows request errors. A failed upload check must still prompt sign-in or retry.
      const fresh=await originalUploads().catch(error=>{
        if(error.message==="401" && expected===offer) showOffer(null);
        throw error;
      });
      if(!panel.open || !start.isConnected || !original.checked || expected!==offer) throw Error("noOriginal");
      if(!fresh || fresh.subject!==expected.subject || fresh.allowed.length!==expected.allowed.length ||
        !expected.allowed.every(ext=>fresh.allowed.includes(ext))) {
        showOffer(fresh);
        throw Error(fresh?"offerChanged":"noOriginal");
      }
      const res=await fetch("/v1/live",{...upload,credentials:"same-origin",cache:"no-store",redirect:"error"});
      if(res.status===401) showOffer(null);
      if(!res.ok) throw Error(String(res.status));
      await join((await res.json()).id);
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
      el("p",tr("The text, cells, shapes and notes of the whole document are shared. This shared view shows only the results of formulas that a protected sheet hides. An original file that you choose to share still contains them. Everybody who may edit can also see its history.",
        "تتم مشاركة نصوص المستند كله وخلاياه وأشكاله وملاحظاته. ولا يُظهر هذا العرض المشترك إلا نتائج الصيغ التي تخفيها ورقة محمية. أما الملف الأصلي الذي تختار مشاركته فيبقى محتويًا عليها. يمكن لكل من يحق له التعديل عرض سجله أيضًا.")),
      notice,
      ...globalThis.maktabLocalCopy?[action(tr("Share the open document","مشاركة المستند المفتوح"),share(current))]:[],
      pick,...["nosos","jadawel","shara2e7","rosoom"].includes(app)?[action(tr("Start an empty one","بدء مستند فارغ"),run(()=>shareVisible(blank(app))))]:[],signin,companyLogin());
    discover();
    window.addEventListener("focus",discover);
    panel.addEventListener("close",()=>window.removeEventListener("focus",discover),{once:true});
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
  function open(){ show(); if(!session) begin(); }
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
    content.append(pass,action(tr("Open the shared document","فتح المستند المشترك"),run(async()=>{
      const {id,offered}=await api("/s/"+link[1],{password:pass.value});
      pass.value="";
      await join(id);
      if(offered) say(offered==="editor"?tr("To edit, sign in and open the link again.","للتعديل، سجّل الدخول ثم افتح الرابط من جديد."):
        tr("To comment, sign in and open the link again.","للتعليق، سجّل الدخول ثم افتح الرابط من جديد."),signin);
    })));
  } else if(invited) {
    show();
    title.textContent=label();
    const enter=run(async()=>{
      const id=invited[1];
      let store, pending=false;
      try {
        store=await previous(id);
        pending=await store?.hasPending();
      } catch { /* Unavailable storage must not hide the room's access response. */ }
      const recoverLogin=()=>say(tr("Sign in to recover your edits","سجّل الدخول لاسترداد تعديلاتك"),signin);
      // The room also returns 403 for anonymous requests. Check for an expired cookie first.
      let info;
      try {
        if(pending && (await request("/v1/live")).status===401) return recoverLogin();
        info=await api("/v1/live/"+id+"/room");
      }
      catch(error) {
        if(error.message==="401" && pending) return recoverLogin();
        if(store && ["403","404"].includes(error.message)) {
          try { await store.clear(); } catch { /* Preserve the original access error. */ }
        }
        throw error;
      }
      finally { store?.close(); }
      await join(id,info);
    });
    content.append(action(tr("Try again","إعادة المحاولة"),enter));
    enter();
  } else open();
}
