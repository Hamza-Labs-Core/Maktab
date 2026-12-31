// The audit log of an organization, for its admins. This browser counts the chain of hashes
// itself: what the server says about it is not taken on trust.
import { csv, jsonExport, verify } from "./live-audit.mjs";
import { el, tr } from "./live-view.mjs";
import { ICONS, icon, press, when, windowOf } from "./live-tools.mjs";

const ROWS=200;
const EVENT={login:["Signed in","تسجيل دخول"],login_denied:["Sign-in refused","رفض تسجيل الدخول"],step_up:["Extra check","تحقق إضافي"],binding:["Account linked","ربط حساب"],
  membership:["Membership changed","تغيير العضوية"],revocation:["Access revoked","إلغاء صلاحية"],acl_change:["Access changed","تغيير الصلاحيات"],
  upload_published:["File published","نشر ملف"],upload_rejected:["File refused","رفض ملف"],upload_expired:["Upload expired","انتهاء مهلة الرفع"],access:["Opened","فتح"],
  access_denied:["Access refused","رفض الوصول"],audit_read:["Audit log read","قراءة سجل التدقيق"],key_rotation:["Key changed","تغيير المفتاح"],recovery:["Recovery","استرداد"],
  export:["Exported","تصدير"],sign_handoff:["Sent for signing","إرسال للتوقيع"]};
const OUTCOME={success:["Success","ناجح"],denied:["Refused","مرفوض"],failed:["Failed","فاشل"]};
/** The whole chain, page by page. Each page is an event too, so the end moves while it is read. */
export async function whole(get) {
  const log=await get(0), records=[...log.records];
  for(let {head}=log;records.length<head.seq;) {
    const page=await get(records.length);
    if(!page.records.length) break;
    records.push(...page.records);
    log.head=head=page.head;
  }
  return {...log,records};
}
function download(name,type,text) {
  const link=el("a");
  Object.assign(link,{href:URL.createObjectURL(new Blob([text],{type})),download:name});
  link.click();
  setTimeout(()=>URL.revokeObjectURL(link.href),60000);
}
export function openCompany({panel,run,api,company}) {
  const badge=el("span",null,"verified-badge"), view=windowOf(panel,"org-card",company.handle), {body}=view;
  const grid=el("dl",null,"oidc-grid"), head=el("div",null,"audit-head"), left=el("div",null,"audit-title-wrap"), files=el("div",null,"export-group");
  for(const [name,value] of [[tr("Issuer URL","عنوان جهة الإصدار"),company.issuer],[tr("Client ID","معرّف العميل"),company.clientId]]) {
    const part=el("div",null,"field"), words=el("dd",value);
    words.dir="ltr";
    part.append(el("dt",name),words);
    grid.append(part);
  }
  badge.setAttribute("role","status");
  badge.hidden=true;
  left.append(el("h4",tr("Audit log","سجل التدقيق"),"drawer-title"),badge);
  head.append(left,files);
  const frame=el("div",null,"audit-frame"), note=el("p",null,"drawer-sub");
  body.append(grid,head,note,frame);
  if(!company.mfa) { note.textContent=tr("Sign in with a second factor to read the audit log.","سجّل الدخول بعامل تحقق ثانٍ لقراءة سجل التدقيق."); return view; }
  note.textContent=tr("Checking…","جارٍ التحقق…");
  run(async()=>{
    const log=await whole(after=>api("/v1/live/audit?after="+after)), result=await verify(log);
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
