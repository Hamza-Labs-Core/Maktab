// The organization of an admin: how its people sign in, and its audit log. This browser counts the
// chain of hashes itself: what the server says about it is not taken on trust. Whoever runs the
// service adds organizations here.
import { csv, jsonExport, verify } from "./live-audit.mjs";
import { el, tr } from "./live-view.mjs";
import { ICONS, field, icon, press, toast, when, windowOf } from "./live-tools.mjs";

const ROWS=200, PAGES=2000;
const EVENT={login:["Signed in","تسجيل دخول"],login_denied:["Sign-in refused","رفض تسجيل الدخول"],step_up:["Extra check","تحقق إضافي"],binding:["Sign-in settings changed","تغيير إعدادات تسجيل الدخول"],
  membership:["Membership changed","تغيير العضوية"],revocation:["Access revoked","إلغاء صلاحية"],acl_change:["Access changed","تغيير الصلاحيات"],
  upload_published:["File published","نشر ملف"],upload_rejected:["File refused","رفض ملف"],upload_expired:["Upload expired","انتهاء مهلة الرفع"],access:["Opened","فتح"],
  access_denied:["Access refused","رفض الوصول"],audit_read:["Audit log read","قراءة سجل التدقيق"],key_rotation:["Key changed","تغيير المفتاح"],recovery:["Recovery","استرداد"],
  export:["Exported","تصدير"],sign_handoff:["Sent for signing","إرسال للتوقيع"]};
const OUTCOME={success:["Success","ناجح"],denied:["Refused","مرفوض"],failed:["Failed","فاشل"]};
/** The whole chain, page by page. Each page is an event too, so the end moves while it is read. */
export async function whole(get) {
  const log=await get(0), records=[...log.records];
  for(let pages=1;log.head;pages++) {
    const last=records.at(-1)?.seq??0;
    if(!(last<log.head.seq)) break;
    if(pages===PAGES) throw Error("long");
    const page=await get(last);
    records.push(...page.records);
    log.head=page.head??log.head;
    // It has to go on from there. If it does not, that is for the check to find, and not to ask for again.
    if(!(page.records.at(-1)?.seq>last)) break;
  }
  return {...log,records};
}
function download(name,type,text) {
  const link=el("a");
  Object.assign(link,{href:URL.createObjectURL(new Blob([text],{type})),download:name});
  link.click();
  setTimeout(()=>URL.revokeObjectURL(link.href),60000);
}
const listed=text=>[...new Set(text.split(/[\s,،;]+/).filter(Boolean))];
/** How the people of an organization sign in. An admin changes all but the issuer: that would make
    every account another one, so it is for whoever runs the service. */
function signIn({panel,run,api,company,saved}) {
  const grid=el("form",null,"oidc-grid"), operator=!!company.operator, fields={};
  const add=(key,name,value,area)=>{
    const part=el("div",null,"field"), label=el("label",name), box=area?el("textarea",null,"text-input"):field(name);
    box.id="oidc-"+key;
    label.htmlFor=box.id;
    // The label over it says it already.
    box.removeAttribute("placeholder");
    Object.assign(box,{value:value??"",dir:"ltr",autocomplete:"off",spellcheck:false,readOnly:!company.mfa});
    part.append(label,box);
    grid.append(part);
    return fields[key]=box;
  };
  if(operator) add("handle",tr("Organization","المؤسسة"),company.handle).readOnly=!!company.handle;
  const issuer=add("issuer",tr("Issuer URL","عنوان جهة الإصدار"),company.issuer);
  issuer.readOnly||=!operator;
  add("clientId",tr("Client ID","معرّف العميل"),company.clientId);
  add("domains",tr("E-mail domains","نطاقات البريد الإلكتروني"),company.domains?.join("\n"),true).rows=2;
  if(company.handle) add("admins",tr("Admin account IDs","معرّفات حسابات المشرفين"),company.admins?.join("\n"),true).rows=2;
  const acts=el("div",null,"oidc-acts"), note=el("p",null,"drawer-sub"), on=el("label",null,"juice-check"), enabled=el("input");
  enabled.type="checkbox";
  enabled.checked=company.enabled??true;
  on.append(enabled,tr("People can sign in","يمكن للأشخاص تسجيل الدخول"));
  note.textContent=company.handle && !company.secret?tr("The client secret is not set up on the server yet.","لم يُضبط سر العميل على الخادم بعد."):"";
  const save=run(async()=>{
    for(const box of Object.values(fields)) box.removeAttribute("aria-invalid");
    const wrong=key=>{ fields[key].setAttribute("aria-invalid","true"); fields[key].focus(); };
    const missing=["handle","issuer","clientId"].find(key=>fields[key] && !fields[key].value.trim());
    if(missing) return wrong(missing);
    let made;
    try {
      made=await api("/v1/live/organization",{handle:(fields.handle?.value??company.handle).trim().toLowerCase(),issuer:issuer.value.trim(),clientId:fields.clientId.value.trim(),
        domains:listed(fields.domains.value),...fields.admins && {admins:listed(fields.admins.value)},...operator && {enabled:enabled.checked}});
    } catch(error) { if(Object.hasOwn(fields,error.field)) wrong(error.field); throw error; }
    console.debug("live.organization.saved");
    toast(panel,tr("Sign-in settings saved","حُفظت إعدادات تسجيل الدخول"));
    saved(made);
  });
  grid.noValidate=true;
  grid.addEventListener("submit",event=>{ event.preventDefault(); save(); });
  acts.append(...operator?[on]:[],...note.textContent?[note]:[]);
  if(company.mfa) { const button=press("btn-black",tr("Save","حفظ"),()=>{}); button.type="submit"; acts.append(button); }
  if(acts.firstChild) grid.append(acts);
  return grid;
}
/** Whoever runs the service names an organization, to add it or to change it. */
export function openOrganizations({panel,run,api,mfa}) {
  const view=windowOf(panel,"org-card",tr("Organizations","المؤسسات")), {body}=view;
  if(!mfa) { body.append(el("p",tr("Sign in with a second factor to change this.","سجّل الدخول بعامل تحقق ثانٍ لتغيير هذا."),"drawer-sub")); return view; }
  const row=el("form",null,"invite-row"), name=field(tr("Organization","المؤسسة")), place=el("div",null,"juice-body"), go=press("btn-outline",tr("Open","فتح"),()=>{});
  const show=company=>place.replaceChildren(signIn({panel,run,api,company:{operator:true,mfa,...company},saved:show}));
  name.dir="ltr";
  go.type="submit";
  row.addEventListener("submit",event=>{
    event.preventDefault();
    run(async()=>{
      const handle=name.value.trim().toLowerCase();
      if(!handle) return name.focus();
      const found=await api("/v1/live/organization?handle="+encodeURIComponent(handle)).catch(error=>{ if(error.message!=="404") throw error; });
      if(view.open) show(found??{});
      if(!found) place.querySelector("input").value=handle;
    })();
  });
  row.append(name,go);
  body.append(row,place);
  show({});
  return view;
}
export function openCompany({panel,run,api,company}) {
  const badge=el("span",null,"verified-badge"), view=windowOf(panel,"org-card",company.handle), {body}=view;
  const head=el("div",null,"audit-head"), left=el("div",null,"audit-title-wrap"), files=el("div",null,"export-group"), settings=el("div");
  const show=now=>settings.replaceChildren(signIn({panel,run,api,company:Object.assign(company,now),saved:show}));
  show();
  badge.setAttribute("role","status");
  badge.hidden=true;
  left.append(el("h4",tr("Audit log","سجل التدقيق"),"drawer-title"),badge);
  head.append(left,files);
  const frame=el("div",null,"audit-frame"), note=el("p",null,"drawer-sub");
  body.append(settings,head,note,frame);
  if(!company.mfa) { note.textContent=tr("Sign in with a second factor to read the audit log.","سجّل الدخول بعامل تحقق ثانٍ لقراءة سجل التدقيق."); return view; }
  note.textContent=tr("Checking…","جارٍ التحقق…");
  run(async()=>{
    const log=await whole(after=>api("/v1/audit?after="+after)), result=await verify(log);
    if(!view.open) return;
    console.debug("live.audit.checked",{ok:result.ok,count:log.records.length});
    badge.dataset.ok=String(result.ok);
    badge.replaceChildren(icon(result.ok?ICONS.check:ICONS.warn),result.ok?tr("Verified","تم التحقق"):tr("Tamper detected at seq "+result.seq,"رُصد تلاعب عند التسلسل "+result.seq));
    badge.hidden=false;
    // What was found goes with the file. A log that was changed is worth keeping as well.
    files.append(press("btn-outline","CSV",()=>download("audit-"+company.handle+".csv","text/csv",csv(log.records))),
      press("btn-outline","JSON",()=>download("audit-"+company.handle+".json","application/json",jsonExport(log))));
    const table=el("table",null,"audit-table"), top=el("tr"), rows=el("tbody"), first=el("thead");
    for(const words of [tr("Seq","التسلسل"),tr("Time","الوقت"),tr("Event","الحدث"),tr("Person","الشخص"),tr("Result","النتيجة")]) { const cell=el("th",words); cell.scope="col"; top.append(cell); }
    first.append(top);
    for(const record of log.records.slice(-ROWS).reverse()) {
      const line=el("tr"), actor=el("td",/^[0-]+$/.test(record.actor)?"—":record.actor.slice(0,8),"mono"), seq=el("td",String(record.seq),"mono");
      actor.title=record.actor;
      if(!result.ok && record.seq>=result.seq) line.classList.add("audit-broken");
      line.append(seq,el("td",when(record.time_ms),"mono"),el("td",EVENT[record.event]?tr(...EVENT[record.event]):record.event),actor,
        el("td",OUTCOME[record.outcome]?tr(...OUTCOME[record.outcome]):record.outcome));
      rows.append(line);
    }
    table.append(first,rows);
    frame.replaceChildren(table);
    frame.tabIndex=0;
    note.textContent=log.records.length>ROWS?tr("The newest "+ROWS+" of "+log.records.length+". The files have all of them.","أحدث "+ROWS+" من أصل "+log.records.length+". تضم الملفات السجل كاملًا."):"";
    note.hidden=!note.textContent;
  })();
  return view;
}
