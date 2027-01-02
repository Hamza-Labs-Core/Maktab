// Who has access to a shared document: people and links in one place. Every change counts at once,
// also for whoever is in the room right now.
import { el, tr } from "./live-view.mjs";
import { ICONS, avatar, field, picture, pick, press, roleName, toast, when, windowOf } from "./live-tools.mjs";

const DAY=864e5;
export const GIVEN=["viewer","commenter","editor"];
const roles=()=>GIVEN.map(role=>[role,roleName(role)]);
const terms=()=>[[1,tr("1 day","يوم واحد")],[7,tr("7 days","٧ أيام")],[30,tr("30 days","٣٠ يومًا")],[365,tr("1 year","سنة واحدة")]];

export function openAccess({panel,ctx,run}) {
  const {session}=ctx, view=windowOf(panel,"share-dialog",tr("Share this document","مشاركة هذا المستند")), {body}=view;
  // Once the document is closed, a late answer or refusal is not for whoever is here now.
  const open=()=>{ if(session.frozen || ctx.session!==session) throw new DOMException("","AbortError"); };
  const ask=async(leaf,to)=>{
    open();
    // This also takes the place of an error.
    try { return await session.ask(leaf,to); } finally { open(); }
  };
  const who=field(tr("Account ID","معرّف الحساب")), role=pick(tr("Role","الدور"),roles(),"viewer"), ends=pick(tr("Access ends in","تنتهي الصلاحية بعد"),terms(),7);
  who.dir="ltr";
  who.autocomplete="off";
  const invite=run(async()=>{
    const subject=who.value.trim();
    if(!subject) return who.focus();
    await ask("invite",{subject,role:role.value,expires:Date.now()+ends.value*DAY});
    who.value="";
    toast(panel,tr("Invited","أُرسلت الدعوة"));
    await load();
  });
  who.addEventListener("keydown",event=>{ if(event.key==="Enter" && !event.isComposing) invite(); });
  const row=el("div",null,"invite-row"), people=el("div",null,"access-list"), links=el("div",null,"access-list"), box=el("div",null,"share-link-box");
  row.append(who,role,ends,press("btn-black",tr("Invite","دعوة"),invite));
  people.setAttribute("role","list");
  links.setAttribute("role","list");

  const access=pick(tr("Link access","صلاحية الرابط"),roles(),"viewer"), until=pick(tr("Link ends in","ينتهي الرابط بعد"),terms(),7);
  const pass=field(tr("Passcode (optional)","رمز المرور (اختياري)"),"password"), url=field(tr("Link","الرابط")), made=el("div",null,"link-controls"), top=el("div",null,"link-meta");
  pass.autocomplete="new-password";
  url.readOnly=true;
  url.dir="ltr";
  made.hidden=true;
  // The secret is shown once. The server keeps no copy of it, so nobody can read it there.
  made.append(url,press("btn-black",tr("Copy link","نسخ الرابط"),run(async()=>{
    try { await navigator.clipboard.writeText(url.value); toast(panel,tr("Link copied","نُسخ الرابط")); }
    catch { url.focus(); url.select(); }
  })));
  const controls=el("div",null,"link-meta-controls"), making=el("div",null,"link-controls"), hint=el("p",null,"drawer-sub");
  controls.append(access,until);
  top.append(el("span",tr("Link access","صلاحية الرابط")),controls);
  making.append(pass,press("btn-outline",tr("Create link","إنشاء رابط"),run(async()=>{
    const {url:address}=await ask("link",{role:access.value,expires:Date.now()+until.value*DAY,...pass.value && {password:pass.value}});
    pass.value="";
    made.hidden=false;
    url.value=address;
    url.focus();
    url.select();
    await load();
  })));
  const explain=()=>{ hint.textContent=access.value==="viewer"?tr("Anyone with the link can view.","يمكن لكل من لديه الرابط المشاهدة."):
    tr("Anyone with the link can view. Signed-in people get this role.","يمكن لكل من لديه الرابط المشاهدة، ويحصل من يسجّل الدخول على هذا الدور."); };
  access.addEventListener("change",explain);
  explain();
  box.append(top,making,hint,made,links);

  const past=el("label",null,"juice-check"), history=el("input");
  history.type="checkbox";
  history.addEventListener("change",run(async()=>{
    try { await ask("access",{history:history.checked}); }
    catch(error){ history.checked=!history.checked; throw error; }
  }));
  past.append(history,tr("Viewers can see earlier versions","يمكن للمشاهدين رؤية الإصدارات السابقة"));
  body.append(row,people,box,past);

  // `came` is the link that somebody has their role from. Less than that they cannot get by name:
  // the link would still give it to them.
  const person=({subject,role:has,expires,link:came})=>{
    const item=el("div",null,"access-row"), name=el("span",null,"access-person"), words=el("bdi",subject), acts=el("span",null,"link-meta-controls");
    const choose=pick(roleName(has)+" · "+subject,came?roles().slice(GIVEN.indexOf(has)):roles(),has);
    choose.title=tr("Until ","حتى ")+when(expires);
    choose.addEventListener("change",run(async()=>{
      try { await ask("invite",{subject,role:choose.value,expires}); toast(panel,tr("Role changed","تغيّر الدور")); }
      finally { await load(); }
    }));
    name.append(avatar(subject),words,...came?[el("span",tr("by link","عبر رابط"),"drawer-sub")]:[]);
    acts.append(choose,picture("juice-icon",tr("Revoke access","إلغاء الصلاحية"),ICONS.remove,run(async()=>{ await ask("revoke",{subject}); toast(panel,tr("Access revoked","أُلغيت الصلاحية")); await load(); })));
    item.append(name,acts);
    item.setAttribute("role","listitem");
    return item;
  };
  const link=({link:id,role:has,expires,pass:locked})=>{
    const item=el("div",null,"access-row"), acts=el("span",null,"link-meta-controls"), name=el("span",null,"access-person");
    name.append(el("bdi",roleName(has)),el("span",tr("until ","حتى ")+when(expires)+(locked?" · "+tr("passcode","رمز مرور"):""),"drawer-sub"));
    acts.append(picture("juice-icon",tr("Revoke link","إلغاء الرابط"),ICONS.remove,run(async()=>{ await ask("revoke",{link:id}); made.hidden=true; toast(panel,tr("Link revoked","أُلغي الرابط")); await load(); })));
    item.append(name,acts);
    item.setAttribute("role","listitem");
    return item;
  };
  let turn=0;
  async function load() {
    const mine=++turn, all=await ask("access");
    // Only the answer to the last question counts.
    if(!view.open || mine!==turn) return;
    const me=el("div",null,"access-row"), name=el("span",null,"access-person");
    name.append(avatar(session.actor),el("span",tr("You","أنت")));
    me.append(name,el("span",roleName("owner"),"mention-role"));
    me.setAttribute("role","listitem");
    // Rebuilt after each change: the focus goes to where it was, by its name.
    const held=body.contains(document.activeElement) && document.activeElement.getAttribute("aria-label");
    people.replaceChildren(me,...all.people.map(person));
    links.replaceChildren(...all.links.map(link));
    links.hidden=!all.links.length;
    history.checked=all.history;
    if(held && !body.contains(document.activeElement)) ([...body.querySelectorAll("[aria-label]")].find(node=>node.getAttribute("aria-label")===held)??who).focus();
  }
  run(load)();
  return view;
}
