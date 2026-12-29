// Optional staging entry. Never read file bytes, the clipboard, speaker notes
// or hidden document metadata into a shared projection.
export function capture(app,find=s=>document.querySelector(s)) {
  const editable=input=>input && !input.readOnly && !input.hidden && !input.disabled;
  if(app==="nosos") {
    const rich=find('#enginePanel[data-engine-rich="true"]') && find("#caretOverlay");
    if(rich) {
      if(!editable(rich) || !rich.dataset.block) return;
      const cell=rich.dataset.cell?".cell."+rich.dataset.cell.replaceAll(",","."):"";
      return {target:"paragraph."+rich.dataset.block+cell,input:rich};
    }
    const input=find("#editorSurface");
    if(editable(input)) return {target:"body",input};
  }
  if(app==="jadawel") {
    const cell=find("#jadawelWorkspace")?.dataset.sheetActive;
    const sheet=find('.sheet-tab[aria-selected="true"]')?.dataset.sheetTab;
    const input=find("#sheetFormulaInput");
    if(cell && sheet && editable(input)) return {target:"cell."+sheet+"."+cell,input};
  }
  if(app==="shara2e7" || app==="rosoom") {
    const id=find(".scene-text:not([hidden])[data-text]")?.dataset.text;
    const input=find("#sceneText");
    if(id && editable(input)) return {target:"shape."+id,input};
  }
  if(app==="wathaeq") {
    const slot=find(".pdf-org-item.active[data-slot-id]")?.dataset.slotId;
    if(slot) return {target:"page."+slot};
  }
}

export function anchor(target,input) {
  const offset=n=>[...input.value.slice(0,n)].length;
  return {target,start:offset(input.selectionStart),end:offset(input.selectionEnd)};
}

const el=(tag,words,cls)=>{
  const node=document.createElement(tag);
  if(words) node.textContent=words;
  if(cls) node.className=cls;
  return node;
};
const tr=(en,ar)=>document.documentElement.lang==="ar"?ar:en;
const action=(words,fn)=>{
  const button=el("button",words,"btn");
  button.type="button";
  button.onclick=fn;
  return button;
};
const input=(name,type="text")=>{
  const field=el("input");
  field.type=type;
  field.placeholder=name;
  field.setAttribute("aria-label",name);
  return field;
};
async function request(path,body) {
  const response=await fetch(path,{method:body?"POST":"GET",headers:{"content-type":"application/json"},
    body:body?JSON.stringify(body):undefined,credentials:"same-origin",cache:"no-store",redirect:"error"});
  if(!response.ok) throw Error(String(response.status));
  return response.json();
}

export function mount(workerPath,launch) {
  const label=()=>tr("Share","مشاركة");
  launch.onclick=open;
  const panel=el("dialog",null,"live-panel");
  panel.setAttribute("aria-label",label());
  document.body.append(panel);
  const title=el("h2"), status=el("output"), peers=el("div",null,"live-peers");
  status.setAttribute("role","status");
  const close=action(tr("Close","إغلاق"),()=>panel.close());
  const fields=el("div"), comments=el("section"), admin=el("section");
  const signin=el("a",tr("Sign in to share","سجّل الدخول للمشاركة"));
  signin.href="/v1/live/login";
  const text=el("textarea");
  text.dir="auto";
  text.rows=7;
  text.setAttribute("aria-label",tr("Shared text","النص المشترك"));
  const range=el("div",null,"live-selection");
  const message=el("p");
  const people=new Map();
  panel.append(close,title,status,message,peers,fields,range,comments,admin);
  let worker,room,snapshot,target,surface,composing=false,saved=false,revoked=false;
  let inputVersion=0,render=0,mirroring=false;
  function sourceActive(){
    if(!surface?.input?.isConnected || !surface.session || !snapshot || revoked) return false;
    const active=capture(snapshot.app);
    return active?.input===surface.input && active.target===target &&
      surface.session===document.querySelector("#enginePanel")?.dataset.localSession;
  }
  function listen() {
    const field=surface?.input;
    if(!field) return;
    field.addEventListener("compositionstart",()=>{if(sourceActive()) composing=true;});
    field.addEventListener("compositionend",()=>{composing=false;});
    field.addEventListener("input",event=>{
      if(mirroring || composing || event.isComposing || text.readOnly || !sourceActive()) return;
      text.value=field.value;
      changed();
    });
    field.addEventListener("select",()=>{
      if(!mirroring && sourceActive()) send({kind:"presence",anchor:anchor(target,field)});
    });
  }
  const names={
    saved:["Saved","تم الحفظ"],local:["Saved on this device","تم الحفظ على هذا الجهاز"],
    offline:["Offline","غير متصل"],revoked:["No longer shared","لم تعد المشاركة متاحة"],
    conflict:["Could not merge. Keep a copy of your edits.","تعذر الدمج. احتفظ بنسخة من تعديلاتك."],
    pending:["Saving…","جارٍ الحفظ…"]
  };
  function state(key) {
    saved=key==="saved";
    status.textContent=tr(...names[key]);
    if(["revoked","conflict"].includes(key)){
      revoked=true;
      text.readOnly=true;
      admin.replaceChildren();
      comments.replaceChildren();
      peers.replaceChildren();
      range.replaceChildren();
    }
    launch.textContent=label()+" · "+status.textContent;
  }
  const run=fn=>async()=>{
    try { message.replaceChildren();await fn(); }
    catch(error) {
      message.textContent=tr("Request failed. Check your access or limits.","تعذر إكمال الطلب. تحقق من صلاحياتك أو الحدود.");
      if(["401","403"].includes(error.message)) message.append(" ",signin);
    }
  };
  function send(event) {
    if(!worker || revoked) return;
    if(event.kind!=="presence" && event.kind!=="paint") state("pending");
    worker.postMessage(event.anchor?{...event,render}:event);
  }
  const cursor=()=>send({kind:"presence",anchor:anchor(target,text)});
  text.onselect=cursor;
  text.onkeyup=cursor;
  text.onclick=cursor;
  text.oncompositionstart=()=>{composing=true;};
  text.oncompositionend=()=>{composing=false;changed();};
  function changed(){
    if(!composing && !text.readOnly) {
      inputVersion++;
      send({kind:"edit",target,text:text.value,version:inputVersion,render});
    }
  }
  text.oninput=changed;
  function presence() {
    peers.replaceChildren();
    range.replaceChildren();
    for(const [actor,selection] of people) {
      const avatar=el("span",actor.slice(0,2).toUpperCase(),"live-avatar");
      avatar.title=actor;
      peers.append(avatar);
      if(selection.target!==target) continue;
      const chars=[...text.value];
      const line=el("div",actor.slice(0,6)+" ");
      line.dir="auto";
      line.append(chars.slice(Math.max(0,selection.start-12),selection.start).join(""),
        el("mark",chars.slice(selection.start,selection.end).join("")||"│"),
        chars.slice(selection.end,selection.end+12).join(""));
      range.append(line);
    }
  }
  function showComments(){
    const allowed=snapshot.role!=="viewer";
    const fresh=input(tr("Comment on selection","علّق على التحديد"));
    const add=action(tr("Comment","تعليق"),()=>{
      if(fresh.value.trim()) send({kind:"comment",text:fresh.value,anchor:anchor(target,text)});
    });
    if(!comments.firstChild && allowed) comments.append(fresh,add);
    if(!allowed) comments.replaceChildren();
    for(const node of comments.querySelectorAll("article")) node.remove();
    for(const c of snapshot.comments){
      const entry=el("article");
      const jump=action(c.detached?tr("Detached","غير مرتبط"):c.actor,()=>{
        text.focus();
        const offset=i=>[...text.value].slice(0,i).join("").length;
        text.setSelectionRange(offset(c.anchor.start),offset(c.anchor.end));
      });
      jump.disabled=c.detached;
      entry.append(jump,el("p",c.text));
      for(const reply of c.replies) entry.append(el("p",reply.actor+" · "+reply.text));
      if(allowed){
        const reply=input(tr("Write a reply","اكتب ردًا"));
        entry.append(reply,action(tr("Reply","رد"),()=>{
          if(reply.value.trim()) send({kind:"reply",thread:c.id,text:reply.value});
        }),action(c.resolved?tr("Reopen","إعادة الفتح"):tr("Resolve","حلّ"),
          ()=>send({kind:"resolve",thread:c.id,resolved:!c.resolved})));
      }
      comments.append(entry);
    }
  }
  function manage() {
    admin.replaceChildren();
    const subject=input(tr("Account ID","معرّف الحساب"));
    const role=el("select");
    role.setAttribute("aria-label",tr("Access","الصلاحية"));
    for(const [key,en,ar] of [["viewer","View","عرض"],["commenter","Comment","تعليق"],["editor","Edit","تعديل"]]){
      const option=el("option",tr(en,ar));option.value=key;role.append(option);
    }
    const expiry=input(tr("Expiry","انتهاء الصلاحية"),"datetime-local");
    const password=input(tr("Optional passcode","رمز مرور اختياري"),"password");
    const url=input(tr("Share URL","رابط المشاركة"),"url"); url.readOnly=true;
    const api=(leaf,body)=>request("/v1/live/"+room+"/"+leaf,body);
    const grant=leaf=>run(async()=>{
      const expires=Date.parse(expiry.value);
      if(!Number.isFinite(expires) || expires<=Date.now()) return expiry.focus();
      const res=await api(leaf,leaf==="link"?{expires,password:password.value}:
        {expires,subject:subject.value,role:role.value});
      password.value="";
      url.value=res.url;url.focus();url.select();
    });
    const stop=action(tr("Save and stop sharing","حفظ وإيقاف المشاركة"),run(async()=>{
      if(!saved || !window.showSaveFilePicker) {
        message.textContent=tr("A confirmed file save is required to stop sharing.","يجب تأكيد حفظ الملف قبل إيقاف المشاركة.");
        return;
      }
      const rev=snapshot.rev;
      const bytes=JSON.stringify({app:snapshot.app,fields:snapshot.fields,comments:snapshot.comments});
      const handle=await window.showSaveFilePicker({suggestedName:"shared-copy.json"});
      const writable=await handle.createWritable();
      await writable.write(bytes);
      await writable.close();
      if(!saved || rev!==snapshot.rev || await (await handle.getFile()).text()!==bytes) throw Error("changed");
      await api("stop",{savedRev:rev});
      state("revoked");
    }));
    admin.append(expiry,subject,role,action(tr("Invite","دعوة"),grant("invite")),
      action(tr("Revoke access","إلغاء الصلاحية"),run(()=>api("revoke",{subject:subject.value}))),
      password,action(tr("Create view link","إنشاء رابط عرض"),grant("link")),url,stop);
  }
  function join(id){
    room=id;
    worker=new Worker(workerPath,{type:"module"});
    const key="maktab-live-"+id;
    const seed=sessionStorage.getItem(key)??JSON.stringify([...crypto.getRandomValues(new Uint8Array(32))]);
    sessionStorage.setItem(key,seed);
    worker.onmessage=({data:{kind,value,version}})=>{
      if(revoked) return;
      if(kind==="status"){
        if(version>=inputVersion || !["saved","local"].includes(value)) state(value);
        return;
      }
      if(kind==="leave"){people.delete(value.actor);presence();return;}
      if(kind==="presence"){people.set(value.actor,value.anchor);presence();return;}
      if(kind!=="snapshot") return;
      const first=!snapshot;
      if(value.waiting || snapshot?.waiting) message.textContent=value.waiting?
        tr("100 people are editing. You can watch until a place opens.","يحرّر ١٠٠ شخص الآن. يمكنك المشاهدة حتى يتاح مكان."):"";
      snapshot=value;
      target??=Object.keys(value.fields)[0];
      title.textContent=value.app+" · "+target;
      text.readOnly=!["owner","editor"].includes(snapshot.role);
      if(first) {
        fields.replaceChildren(text);
        if(snapshot.role==="owner") manage();
        listen();
      }
      const paint=!composing && value.version>=inputVersion;
      if(paint) render=value.render;
      send({kind:"paint",render,seen:value.render});
      if(paint){
        const next=value.fields[target].text;
        if(text.value!==next) {
          const {selectionStart,selectionEnd}=text;
          text.value=next;
          text.setSelectionRange(selectionStart,selectionEnd);
        }
      }
      if(first) cursor();
      if(paint && !text.readOnly && sourceActive() && surface.input.value!==text.value){
        mirroring=true;
        try {
          surface.input.value=text.value;
          surface.input.dispatchEvent(new InputEvent("input",{bubbles:true,inputType:"insertText"}));
        } finally { mirroring=false; }
      }
      showComments();presence();
    };
    worker.onerror=()=>state("conflict");
    worker.postMessage({kind:"join",room,seed:new Uint8Array(JSON.parse(seed))});
  }
  function open(){
    panel.showModal();
    if(room) return;
    title.textContent=label();
    const app=document.querySelector("#main-workspace")?.dataset.editor;
    surface=capture(app);
    if(surface) surface.session=document.querySelector("#enginePanel")?.dataset.localSession;
    if(!surface) {
      fields.replaceChildren(el("p",tr("Select editable text, a cell, a shape or a PDF page.","حدّد نصًا أو خلية أو شكلاً أو صفحة PDF.")));
      return;
    }
    target=surface.target;
    const value=surface.input?.value??"";
    const preview=el("pre",value);
    const start=action(tr("Share this selection","مشاركة هذا التحديد"),run(async()=>{
      const result=await request("/v1/live",{app,fields:{[target]:value}});
      join(result.id);
    }));
    fields.replaceChildren(el("p",tr("Only this field is shared. Editors can see its history.","تتم مشاركة هذا الحقل فقط. يمكن للمحررين عرض سجله.")),
      preview,start,signin);
  }
  const share=/^#s\/([a-f0-9]{96})$/.exec(location.hash);
  const invite=/^#live\/([a-f0-9-]{36})$/.exec(location.hash);
  if(share || invite) {
    panel.showModal();
    if(share){
      history.replaceState(null,"","/");
      const pass=input(tr("Passcode if required","رمز المرور إن لزم"),"password");
      fields.append(pass,action(tr("Open shared document","فتح المستند المشترك"),run(async()=>{
        const result=await request("/s/"+share[1],{password:pass.value});
        pass.value="";
        join(result.id);
      })));
    } else run(async()=>{
      await request("/v1/live/"+invite[1]+"/projection");
      join(invite[1]);
    })();
  } else open();
}
