// People at one shared document in real browsers: the panel as it is published, against the real
// room. One engine can be chosen with MAKTAB_BROWSER.
import test from "node:test";
import { strict as assert } from "node:assert";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { chromium, firefox, webkit } from "playwright";
import type { Browser, Page, Route } from "playwright";
import { host, release } from "./live-host.ts";
import { follow } from "../../crates/maktab-web/js/live-audit.mjs";

const engines=[chromium,firefox,webkit].filter(engine=>!process.env.MAKTAB_BROWSER || engine.name()===process.env.MAKTAB_BROWSER);
const fixture=(name:string)=>"tests/web/fixtures/desktop/"+name;
const files=release();
test.after(()=>files.remove());

test("the browser host rejects invalid and over-budget originals without creating a room",async t=>{
  const server=await host(files.out);
  t.after(()=>server.close());
  const {pack}=await import("../../workers/cloud-server/tests/office.ts");
  const {LIMITS}=await import("../../crates/maktab-web/js/live-document.mjs");
  for(const [body,status] of [[new Uint8Array([1,2,3]),400],[pack({"[Content_Types].xml":" ".repeat(LIMITS.bytes+1)}),413]] as const) {
    const response=await fetch(server.origin+"/v1/live",{method:"POST",body,headers:{
      origin:server.origin,cookie:"who=alice","content-type":"application/octet-stream","import-profile":"native-review",
      "source-format":"docx","source-sha256":createHash("sha256").update(body).digest("hex"),"manifest-digest":"0".repeat(64)}});
    assert.equal(response.status,status);
    assert.equal(response.headers.get("cache-control"),"no-store");
    assert.equal((await response.json()).error,status===400?"invalid":"limit");
  }
  assert.equal(server.rooms.size,0);
  assert.deepEqual(server.problems,[]);
});

/** The window for sharing knows who is here. Only then is the original file on offer. */
const known=(page:Page)=>page.locator("dialog").getByRole("checkbox",{name:/original file|الملف الأصلي/i});
/** Signs in again after signing out in the panel. The cookie alone is worth nothing by then. */
const returns=async(t:any,page:Page,server:any,name:string)=>{
  server.signIn(name);
  await page.context().addCookies([{name:"who",value:name,url:server.origin}]);
  await t.waitFor(async()=>{
    // While the last question is still open, another look asks nothing.
    await page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    assert.equal(await known(page).isVisible(),true);
  },{timeout:10000});
};

const SAVED=["Saved","تم الحفظ"];
const saved=(page:Page)=>page.waitForFunction(words=>words.includes(document.querySelector("dialog output")?.textContent!),SAVED);
const fields=(page:Page)=>page.locator(".live-text > .live-words > textarea");
const texts=(page:Page)=>fields(page).evaluateAll(areas=>areas.map(area=>(area as HTMLTextAreaElement).value));
/** What the journal on the device holds, as it lies there. */
const kept=(page:Page)=>page.evaluate(()=>new Promise<string[]>((resolve,reject)=>{
  const opening=indexedDB.open("maktab-live");
  opening.onerror=()=>reject(opening.error);
  opening.onsuccess=()=>{
    const all=opening.result.transaction("edits").objectStore("edits").getAll();
    all.onsuccess=()=>{ opening.result.close(); resolve(all.result.map((item:any)=>JSON.stringify(item)+new TextDecoder("latin1").decode(item.bytes)+new TextDecoder().decode(item.bytes))); };
  };
}));
/** Until a page shows what the database has, and nothing more is on its way. */
async function same(server:any,id:string,pages:Page[]) {
  let want:string[]=[], seen:string[][]=[];
  for(let i=0;i<100;i++) {
    await Promise.all(pages.map(saved));
    want=server.stored(id).list().filter((n:any)=>n.kind==="paragraph").map((n:any)=>n.text);
    seen=await Promise.all(pages.map(texts));
    if(seen.every(list=>JSON.stringify(list)===JSON.stringify(want))) return want;
    await new Promise(resolve=>setTimeout(resolve,50));
  }
  assert.deepEqual(seen,pages.map(()=>want));
  return want;
}
async function setup(t:any,browser:Browser) {
  const server=await host(files.out), errors:string[]=[], refused:string[]=[];
  t.after(()=>server.close());
  const person=async(name:string,lang="en",app="nosos",hash="")=>{
    const context=await browser.newContext({viewport:{width:1280,height:800},acceptDownloads:true});
    t.after(()=>context.close());
    if(name) await context.addCookies([{name:"who",value:name,url:server.origin}]);
    const page=await context.newPage();
    page.setDefaultTimeout(15000);
    page.on("pageerror",error=>errors.push(name+": "+error.message));
    page.on("console",message=>{ if(/Content.Security.Policy|refused/i.test(message.text())) refused.push(name+": "+message.text()); });
    await page.goto(server.origin+"/"+lang+"/"+app+hash);
    return page;
  };
  /** Share a file as its owner. */
  const share=async(app:string,file:string)=>{
    const page=await person("alice","en",app);
    await page.locator("#liveShare").click();
    await page.locator('dialog input[type="file"]').setInputFiles(file);
    await saved(page);
    const id=/#live\/(.*)/.exec(page.url())![1];
    return {page,id};
  };
  const well=async(...pages:Page[])=>{
    assert.deepEqual(server.problems,[]);
    assert.deepEqual(errors,[]);
    assert.deepEqual(refused,[]);
    for(const page of pages) assert.deepEqual(await page.evaluate(()=>(globalThis as any).leaked),[]);
  };
  return {server,person,share,well};
}
/** The same tab opens this address as a new page, also if only its end is another one. */
const anew=async(page:Page,url:string)=>{ await page.goto("about:blank"); await page.goto(url); };
/** The next sign-out request of a page stays unanswered until the test answers it. */
async function holdLogout(page:Page) {
  // The page gives up after a while. Here only the test decides when.
  await page.evaluate(()=>{ AbortSignal.timeout=()=>new AbortController().signal; });
  let arrived:(route:Route)=>void=()=>{};
  const held=new Promise<Route>(resolve=>{ arrived=resolve; });
  await page.route("**/v1/live/signout",route=>arrived(route),{times:1});
  return {route:held};
}
const rooms=(page:Page,mode:string,state:"held"|"pending",count:number)=>page.waitForFunction(async([mode,state,count])=>
  (await navigator.locks.query())[state as "held"]!.filter(lock=>lock.name==="live-room" && lock.mode===mode).length===count,[mode,state,count] as const);
/** The next answer to this leaf of the document is there, and the page gets it when the test says so. */
const holdAnswer=(page:Page,leaf:string)=>page.evaluate(leaf=>{
  const real=globalThis.fetch, state=globalThis as any;
  state.answer=null;
  globalThis.fetch=async(...request)=>{
    if(!String(request[0]).endsWith(leaf)) return real(...request);
    globalThis.fetch=real;
    const answer=await real(...request);
    await new Promise<void>(go=>{ state.answer=go; });
    return answer;
  };
},leaf);
const answerHeld=(page:Page)=>page.waitForFunction(()=>(globalThis as any).answer);
const giveAnswer=(page:Page)=>page.evaluate(()=>{ (globalThis as any).answer(); });
/** What the room sends to somebody waits until the function that this gives is called. */
function late(sockets:Set<any>,who:string) {
  const ends=[...sockets].filter(end=>end.who===who).map(end=>{
    const {send}=end, held:Uint8Array[]=[];
    end.send=(data:Uint8Array)=>{ held.push(data.slice()); };
    return ()=>{ end.send=send; for(const data of held) send(data); };
  });
  assert.ok(ends.length);
  return ()=>{ for(const go of ends) go(); };
}
/** A page that lost its connection comes back only when it hears that it is online. */
const noRetry=(page:Page)=>page.evaluate(()=>{
  const real=globalThis.setTimeout, state=globalThis as any;
  state.retry=()=>{ globalThis.setTimeout=real; };
  globalThis.setTimeout=((fn:any,ms=0,...rest:any[])=>ms>500 && ms<=800?0:real(fn,ms,...rest)) as any;
});
/** Nothing that a test calls a canary is in the panel, also not in a field. */
const concealed=async(page:Page)=>assert.doesNotMatch(await page.locator("dialog.live-panel").evaluate(el=>el.textContent+[...el.querySelectorAll("input,textarea")].map(field=>(field as HTMLInputElement).value).join()),/canary/);
/** Whether the browser would ask before this page is closed. */
const warns=(page:Page)=>page.evaluate(()=>!window.dispatchEvent(new Event("beforeunload",{cancelable:true})));
const button=(page:Page,name:string)=>page.locator("dialog").getByRole("button",{name,exact:true});
const uploadRequest=(page:Page)=>page.waitForRequest(req=>new URL(req.url()).pathname==="/v1/live" && req.method()==="POST");

const tab=(page:Page,name:string)=>page.locator("aside").getByRole("tab",{name,exact:true});
const radio=(page:Page,name:string)=>page.getByRole("radiogroup").getByRole("radio",{name,exact:true});
const formats=(page:Page)=>page.getByRole("radiogroup").getByRole("radio").evaluateAll(items=>items.map(item=>item.getAttribute("aria-label")));
const allowDownloads=(page:Page)=>page.evaluate(()=>{
  delete (window as any).showSaveFilePicker;
  (Window.prototype as any).showSaveFilePicker=undefined;
});

for(const engine of engines) test(engine.name(),{concurrency:false},async t=>{
  const browser=await engine.launch();
  await t.test("the original package is opt-in and clean export is explicit",async t=>{
    const {person,well}=await setup(t,browser);
    const page=await person("alice");
    await page.locator("#liveShare").click();
    assert.equal(await page.getByRole("checkbox",{name:/original file/i}).isChecked(),false);
    const sent=uploadRequest(page);
    await page.locator('dialog input[type="file"]').setInputFiles(fixture("Loom Yard.docx"));
    await saved(page);
    assert.equal((await sent).headers()["content-type"],"application/json");
    await button(page,"Save a copy without history").waitFor();
    await well(page);
  });
  t.after(()=>browser.close());

  await t.test("a new empty document ignores original-file consent and reads no local copy",async t=>{
    const {person,well}=await setup(t,browser);
    const page=await person("alice");
    await page.evaluate(()=>{ Object.assign(globalThis,{localReads:0,maktabLocalCopy:()=>{ (globalThis as any).localReads++; }}); });
    await page.locator("#liveShare").click();
    await page.getByRole("checkbox",{name:/original file/i}).check();
    const sent=uploadRequest(page);
    await button(page,"Start an empty one").click();
    await saved(page);
    const request=await sent;
    assert.equal(request.headers()["content-type"],"application/json");
    assert.deepEqual(request.postDataJSON(),{app:"nosos",nodes:[{ref:"0",kind:"paragraph"}]});
    assert.equal(await page.evaluate(()=>(globalThis as any).localReads),0);
    await well(page);
  });

  await t.test("only an explicit opt-in sends the original package to a supporting host",async t=>{
    const {person,well}=await setup(t,browser);
    const page=await person("alice"), file=fixture("Loom Yard.docx");
    await page.locator("#liveShare").click();
    await page.getByRole("checkbox",{name:/original file.*deleted revisions, speaker notes and properties/i}).check();
    const sent=uploadRequest(page);
    await page.locator('dialog input[type="file"]').setInputFiles(file);
    await saved(page);
    const headers=(await sent).headers();
    assert.equal(headers["content-type"],"application/octet-stream");
    assert.equal(headers["import-profile"],"native-review");
    assert.equal(headers["source-format"],"docx");
    assert.equal(headers["source-sha256"],createHash("sha256").update(readFileSync(file)).digest("hex"));
    await well(page);
  });

  await t.test("unknown, malformed and legacy capabilities leave visible sharing available",async t=>{
    const {person,well}=await setup(t,browser);
    const page=await person("alice");
    for(const originalUploadFormats of [["unknown"],["docx","docx"],["docx",null],"docx",undefined]) {
      await page.route("**/v1/live",route=>route.fulfill({json:{subject:"alice",originalUploadFormats},headers:{"live-session":"canary"}}),{times:1});
      await page.locator("#liveShare").click();
      await page.getByText(/Only visible content is uploaded\.$/).waitFor();
      assert.equal(await page.getByRole("checkbox",{name:/original file/i}).count(),0);
      if(originalUploadFormats!==undefined) await page.keyboard.press("Escape");
    }
    const sent=uploadRequest(page);
    await page.locator('dialog input[type="file"]').setInputFiles(fixture("Loom Yard.docx"));
    await saved(page);
    assert.equal((await sent).headers()["content-type"],"application/json");
    await well(page);
  });

  await t.test("a format outside the offer or a withdrawn offer sends neither original nor visible copy",async t=>{
    const {server,person,well}=await setup(t,browser);
    const page=await person("alice"), uploads:string[]=[];
    page.on("request",req=>{
      if(req.url()===server.origin+"/v1/live" && req.method()==="POST") uploads.push(req.headers()["content-type"]);
    });
    await page.route("**/v1/live",route=>route.fulfill({json:{subject:"alice",originalUploadFormats:["docx"]},headers:{"live-session":"canary"}}),{times:1});
    await page.locator("#liveShare").click();
    await page.getByRole("checkbox",{name:/original file/i}).check();
    const input=page.locator('dialog input[type="file"]'), refused=page.getByText("Nothing was uploaded.");
    await input.setInputFiles(fixture("agreement-en.pdf"));
    await refused.waitFor();
    // Even if DOCX is still allowed, the consent was for a different offer.
    await page.route("**/v1/live",route=>route.fulfill({json:{subject:"alice",originalUploadFormats:["docx","pdf"]},headers:{"live-session":"canary"}}),{times:1});
    await input.setInputFiles(fixture("Loom Yard.docx"));
    await page.getByText("Review the options and try again.").waitFor();
    const updated=page.getByRole("checkbox",{name:/original file.*DOCX, PDF/i});
    assert.equal(await updated.isChecked(),false);
    await updated.check();
    await page.route("**/v1/live",route=>route.fulfill({json:{subject:"alice",originalUploadFormats:[]},headers:{"live-session":"canary"}}),{times:1});
    await input.setInputFiles(fixture("Loom Yard.docx"));
    await refused.waitFor();
    await page.getByText(/Only visible content is uploaded\.$/).waitFor();
    assert.equal(await page.getByRole("checkbox",{name:/original file/i}).count(),0);
    assert.deepEqual(uploads,[]);
    await well(page);
  });

  await t.test("an expired session prompts sign-in and the same file can be retried after a temporary error",async t=>{
    const {server,person,well}=await setup(t,browser);
    const page=await person("alice"), file=fixture("Loom Yard.docx"), uploads:string[]=[];
    const original=page.getByRole("checkbox",{name:/original file/i}), input=page.locator('dialog input[type="file"]');
    page.on("request",req=>{
      if(req.url()===server.origin+"/v1/live" && req.method()==="POST") uploads.push(req.headers()["content-type"]);
    });
    await page.locator("#liveShare").click();
    await original.check();
    await page.route("**/v1/live",route=>route.fulfill({status:401,json:{error:"login"}}),{times:1});
    await input.setInputFiles(file);
    const alert=page.locator(".live-message");
    await alert.filter({hasText:"Sign in, then try again."}).waitFor();
    assert.equal(await alert.getByRole("link",{name:"Sign in"}).getAttribute("href"),"/v1/live/login");
    assert.equal(await input.inputValue(),"");
    await page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    assert.equal(await original.isChecked(),false);
    await original.check();
    await page.route("**/v1/live",route=>route.fulfill({status:503,json:{error:"unavailable"}}),{times:1});
    await input.setInputFiles(file);
    await page.getByText("That did not work. Try again.").waitFor();
    assert.equal(await input.inputValue(),"");
    assert.deepEqual(uploads,[]);
    await input.setInputFiles(file);
    await saved(page);
    assert.deepEqual(uploads,["application/octet-stream"]);
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("share sidebar keyboard, contrast and zoom in "+lang,async t=>{
    const {person,well}=await setup(t,browser);
    const page=await person("alice",lang);
    const ar=lang==="ar", names=ar?["الغرفة","الأشخاص","دعوة"]:["Room","People","Invite"];
    await page.locator("#liveShare").click();
    await page.locator('dialog input[type="file"]').setInputFiles(fixture("Loom Yard.docx"));
    await saved(page);
    const side=page.locator(".live-panel > aside"), tabs=side.getByRole("tablist");
    assert.equal(await tabs.count(),1);
    assert.equal(await page.locator("dialog > header output").getAttribute("aria-live"),"polite");
    assert.equal(await tabs.getByRole("tab").count(),3);
    const chosen=async(index:number)=>{
      const active=tab(page,names[index]);
      assert.equal(await active.getAttribute("aria-selected"),"true");
      assert.equal(await tabs.locator('[tabindex="0"]').count(),1);
      assert.ok(await active.evaluate(el=>el===document.activeElement && el.tabIndex===0 &&
        document.getElementById(el.getAttribute("aria-controls")!)?.getAttribute("aria-labelledby")===el.id));
      assert.equal(await side.getByRole("tabpanel",{name:names[index]}).count(),1);
    };
    await tab(page,names[0]).focus();
    await chosen(0);
    await side.getByRole("tabpanel").getByText(ar?"يمكن للمحررين رؤية التغييرات السابقة، بما في ذلك النص المحذوف.":
      "Editors can see earlier changes, including deleted text.",{exact:true}).waitFor();
    for(const [key,index] of [[ar?"ArrowLeft":"ArrowRight",1],["End",2],[ar?"ArrowRight":"ArrowLeft",1],
      ["Home",0],[ar?"ArrowRight":"ArrowLeft",2]] as const) {
      await page.keyboard.press(key);
      await chosen(index);
    }
    for(const index of [1,2,0]) {
      await tab(page,names[index]).click();
      await chosen(index);
    }
    const group=side.getByRole("radiogroup");
    await radio(page,"ODT").focus();
    for(const [key,format] of [["ArrowDown","MD"],["End","JSON"],["Home","ODT"],[ar?"ArrowLeft":"ArrowRight","MD"],["ArrowUp","ODT"]]) {
      await page.keyboard.press(key);
      assert.equal(await group.locator('[aria-checked="true"]').count(),1);
      assert.equal(await group.locator('[tabindex="0"]').count(),1);
      assert.ok(await radio(page,format).evaluate(el=>el===document.activeElement && el.tabIndex===0 && el.getAttribute("aria-checked")==="true"));
    }
    const primary=button(page,ar?"تصدير ODT":"Export ODT");
    for(const theme of ["light","dark"]) {
      await page.evaluate(theme=>{document.documentElement.dataset.theme=theme;},theme);
      for(const control of [primary,tab(page,names[0]),radio(page,"ODT")]) {
        const ratio=await control.evaluate(el=>{
          const luminance=(css:string)=>css.match(/\d+/g)!.slice(0,3).reduce((total,n,i)=>{
            const v=Number(n)/255;
            return total+[.2126,.7152,.0722][i]*(v<=.04045?v/12.92:((v+.055)/1.055)**2.4);
          },.05);
          const style=getComputedStyle(el), a=luminance(style.color), b=luminance(style.backgroundColor);
          return Math.max(a,b)/Math.min(a,b);
        });
        assert.ok(ratio>=4.5,theme+" contrast "+ratio);
      }
    }
    // A 1280x800 viewport at 200% zoom has 640x400 CSS pixels.
    await page.setViewportSize({width:640,height:400});
    if(engine===chromium) await page.emulateMedia({forcedColors:"active"});
    for(const name of names) {
      await tab(page,name).click();
      assert.ok(await side.evaluate(el=>el.scrollWidth<=el.clientWidth && el.clientHeight>0));
      assert.ok(await side.getByRole("tabpanel").evaluate(el=>el.scrollWidth<=el.clientWidth));
    }
    await tab(page,names[0]).click();
    await radio(page,"JSON").focus();
    await page.keyboard.press("ArrowUp");
    if(engine===chromium) {
      assert.ok(await page.evaluate(()=>matchMedia("(forced-colors: active)").matches));
      for(const selector of ['[aria-selected="true"]','[aria-checked="true"]'])
        assert.ok(await side.locator(selector).first().evaluate(el=>getComputedStyle(el).borderStyle==="solid" && parseFloat(getComputedStyle(el).borderWidth)>=2));
    }
    await well(page);
  });

  await t.test("each app offers only its own formats and a verified original downloads unchanged",{timeout:60000},async t=>{
    const {person,well}=await setup(t,browser);
    for(const [app,file,expected] of [
      ["nosos","Loom Yard.docx","DOCX ODT MD TXT JSON"],
      ["jadawel","sales-en-light.xlsx","XLSX ODS CSV TSV JSON"],
      ["shara2e7","Tideline.pptx","PPTX ODP JSON"],
      ["rosoom","Contract_approval.drawio","VSDX DRAWIO SVG JSON"],
      ["wathaeq","agreement-en.pdf","XFDF MD JSON"]
    ]) {
      const page=await person("alice","en",app);
      await page.locator("#liveShare").click();
      await allowDownloads(page);
      // The panel fixture has no compiled engines. An unchanged verified original needs no worker call.
      await page.evaluate(app=>{
        const g=globalThis as any, manifest=JSON.parse(g.maktabManifest.json);
        manifest.workers[app]="/unused.js";
        g.maktabManifest={json:JSON.stringify(manifest)};
      },app);
      const original=readFileSync(fixture(file));
      if(app==="nosos") await page.getByRole("checkbox",{name:/original file/i}).check();
      await page.locator('dialog input[type="file"]').setInputFiles(fixture(file));
      await saved(page);
      assert.deepEqual(await formats(page),expected.split(" "),app);
      if(app==="nosos") {
        await radio(page,"DOCX").click();
        await page.locator("aside").getByText("Original file",{exact:true}).waitFor();
        const source=page.waitForResponse(res=>res.url().endsWith("/source"));
        const [download]=await Promise.all([page.waitForEvent("download"),button(page,"Export DOCX").click()]);
        assert.equal((await source).headers()["cache-control"],"no-store");
        assert.deepEqual(readFileSync(await download.path()),original);
      } else if(app!=="wathaeq") {
        await page.locator("aside").getByText(/Rebuilt copies may lose formatting/).waitFor();
      }
      await well(page);
    }
  });

  await t.test("original sharing refuses non-native and unreadable files before upload",async t=>{
    const {person,well}=await setup(t,browser);
    const page=await person("alice");
    await page.locator("#liveShare").click();
    await page.getByRole("checkbox",{name:/original file/i}).check();
    const input=page.locator('dialog input[type="file"]');
    for(const [name,expected] of [["notes.txt","This kind of file cannot be shared yet."],["bad.docx","This file could not be read."]]) {
      await input.setInputFiles({name,mimeType:"application/octet-stream",buffer:Buffer.from("text")});
      await page.locator(".live-message:not(:empty)").waitFor();
      assert.equal(await page.locator(".live-message").textContent(),expected);
    }
    await well(page);
  });

  await t.test("PDF waits for source confirmation and cannot be downloaded without history",async t=>{
    const {person,well}=await setup(t,browser);
    const page=await person("alice","en","wathaeq");
    await page.locator("#liveShare").click();
    await page.evaluate(()=>{
      const g=globalThis as any, manifest=JSON.parse(g.maktabManifest.json);
      manifest.workers.wathaeq="/unused.js";
      g.maktabManifest={json:JSON.stringify(manifest)};
      delete g.showSaveFilePicker;
      (Window.prototype as any).showSaveFilePicker=undefined;
    });
    const file=fixture("agreement-en.pdf"), original=readFileSync(file);
    await page.getByRole("checkbox",{name:/original file/i}).check();
    let joined=false;
    const gate=Promise.withResolvers<void>();
    await page.route("**/room",async route=>{
      if(!joined){joined=true;return route.continue();}
      await gate.promise;
      await route.continue();
    });
    await page.locator('dialog input[type="file"]').setInputFiles(file);
    await saved(page);
    const clean=button(page,"Save a copy without history");
    try { assert.deepEqual(await formats(page),["XFDF","MD","JSON"]); }
    finally { gate.resolve(); }
    await radio(page,"PDF").click();
    assert.equal(await clean.isDisabled(),true);
    const [download]=await Promise.all([page.waitForEvent("download"),button(page,"Export PDF").click()]);
    assert.deepEqual(readFileSync(await download.path()),original);
    await radio(page,"XFDF").click();
    assert.equal(await clean.isEnabled(),true);
    await well(page);
  });

  await t.test("a whole Word document: writing together, formatting, suggestions, offline edits and revocation",{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const [name,role] of [["bob","editor"],["carol","viewer"],["dave","commenter"]]) server.grant(id,name,role);
    const [bob,carol,dave]=await Promise.all([person("bob","ar","nosos","#live/"+id),person("carol","en","nosos","#live/"+id),person("dave","en","nosos","#live/"+id)]);
    const all=[alice,bob,carol,dave];
    const first=await same(server,id,all);
    assert.ok(first.length>5);
    assert.equal(await fields(carol).first().getAttribute("readonly"),"");

    // Two people at once, in one paragraph and in different ones.
    await fields(alice).nth(1).focus();
    await alice.keyboard.press("Control+End");
    await fields(bob).nth(1).focus();
    await bob.keyboard.press("Control+Home");
    await Promise.all([alice.keyboard.type(" from Alice"),bob.keyboard.type("من بوب ")]);
    await fields(bob).nth(2).focus();
    await bob.keyboard.press("Control+End");
    await bob.keyboard.press("Enter");
    await bob.keyboard.type("فقرة جديدة 🙂");
    let now=await same(server,id,all);
    assert.equal(now[1],"من بوب "+first[1]+" from Alice");
    assert.equal(now[3],"فقرة جديدة 🙂");
    assert.equal(now.length,first.length+1);

    // Others see where somebody is, and formatting.
    await fields(alice).nth(3).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); });
    await bob.locator(".live-words.live-here").filter({has:bob.locator("textarea")}).first().waitFor();
    await button(alice,"Bold").click();
    await carol.locator(".live-mixed .live-bold").filter({hasText:"فقرة"}).waitFor();
    assert.equal(await button(alice,"Bold").getAttribute("aria-pressed"),"true");

    // A suggestion of somebody who may only comment, taken by an editor.
    await fields(dave).nth(3).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(5,10); });
    await dave.getByPlaceholder("Comment on the selection").fill("Shorter?");
    await dave.getByLabel("Suggest other words").check();
    await dave.getByLabel("Suggested text").fill("قصيرة");
    await button(dave,"Comment").click();
    await alice.locator("article").getByText("Shorter?").waitFor().catch(async error=>{
      throw Error("dave: "+await dave.locator("dialog").innerText(),{cause:error});
    });
    assert.equal(await button(dave,"Accept").count(),0);
    await allowDownloads(alice);
    await radio(alice,"JSON").click();
    for(const [label,includesThread] of [["Export JSON",true],["Save a copy without history",false]] as const) {
      const [download]=await Promise.all([alice.waitForEvent("download"),button(alice,label).click()]);
      const copy=JSON.parse(readFileSync(await download.path(),"utf8"));
      assert.equal(JSON.stringify(copy.threads).includes("Shorter?"),includesThread);
      assert.ok(copy.nodes.length>5);
    }
    await button(alice,"Accept").click();
    now=await same(server,id,all);
    assert.equal(now[3],"فقرة قصيرة 🙂");
    await carol.locator("article.live-settled").getByText("accepted").waitFor();

    // Without a connection: the edit is kept, also when the page is loaded again.
    server.offline("bob");
    await bob.locator('output[data-state="offline"]').waitFor();
    await fields(bob).first().focus();
    await bob.keyboard.press("Control+End");
    await bob.keyboard.type(" دون اتصال");
    await fields(alice).first().focus();
    await alice.keyboard.press("Control+Home");
    await alice.keyboard.type("Meanwhile ");
    for(let i=0;(await kept(bob)).length<10;i++){ assert.ok(i<200); await bob.waitForTimeout(50); }
    assert.doesNotMatch((await kept(bob)).join(),/اتصال|nosos|text_insert/);
    await bob.reload();
    await bob.getByRole("alert").getByText("تعذّر إكمال الطلب").waitFor();
    server.online("bob");
    await button(bob,"إعادة المحاولة").click();
    now=await same(server,id,all);
    assert.equal(now[0],"Meanwhile "+first[0]+" دون اتصال");

    // Access that is taken away ends at once, and what is on the screen stays readable.
    await tab(alice,"People").click();
    await alice.getByRole("tabpanel").getByLabel("Account ID").fill("bob");
    await button(alice,"Revoke access").click();
    await bob.locator('output[data-state="revoked"]').waitFor();
    assert.equal(await fields(bob).first().getAttribute("readonly"),"");
    assert.equal((await texts(bob))[0],now[0]);
    for(let i=0;(await kept(bob)).length;i++){ assert.ok(i<100); await bob.waitForTimeout(50); }
    await fields(alice).first().focus();
    await alice.keyboard.type("x");
    await same(server,id,[alice,carol,dave]);
    await well(...all);
  });

  for(const sealed of [false,true]) await t.test("cross-tab recovery of "+(sealed?"a private branch":"the pending queue"),{timeout:60000},async t=>{
    const {server,share,well}=await setup(t,browser);
    const {page,id}=await share("nosos",fixture("Loom Yard.docx"));
    const context=page.context(), url=page.url(), room=server.rooms.get(id), canary="private-draft-0734.docx";
    const path="/v1/live/"+id+"/recovery", logs:string[]=[];
    context.on("console",msg=>logs.push(msg.text()));
    const signIn=(value:string)=>context.addCookies([{name:"who",value,url:server.origin}]);
    const reopen=async()=>{
      const tab=await context.newPage();
      tab.setDefaultTimeout(12000);
      await tab.goto(url);
      return tab;
    };
    const list=(p:Page)=>p.evaluate(async path=>(await (await fetch(path)).json()).branches as string[],path);
    server.grant(id,"bob","editor");
    await page.evaluate(()=>{ WebSocket.prototype.send=()=>{}; });
    await fields(page).first().fill(canary);
    await page.locator('output[data-state="local"]').waitFor();
    if(sealed) {
      [...room.sockets].find(s=>s.who==="alice").ws.close(4002);
      await page.locator(".recovery-prompt").waitFor();
    }
    assert.ok(await page.evaluate(id=>!sessionStorage.getItem("maktab-live-"+id),id));
    await t.waitFor(async()=>assert.equal((await list(page)).length,1),{timeout:8000});
    const [branch]=await list(page);
    const raw=await page.evaluate(async path=>new TextDecoder().decode(await (await fetch(path)).arrayBuffer()),path+"/"+branch);
    assert.ok(!raw.includes(canary));
    await page.evaluate(()=>sessionStorage.clear());
    await page.close();
    await signIn("bob");
    const other=await reopen();
    await saved(other);
    assert.deepEqual(await list(other),[]);
    assert.equal(await other.locator(".recovery-prompt").count(),0);
    assert.ok(!(await texts(other)).includes(canary));
    assert.equal(room.store.row.rev,0);
    const extractable=await other.evaluate(async sealed=>{
      const db=await new Promise<IDBDatabase>(resolve=>{
        const open=indexedDB.open("maktab-live"); open.onsuccess=()=>resolve(open.result);
      });
      const tx=db.transaction(["devices","branches","meta"],"readwrite");
      const keys=tx.objectStore("devices").getAll();
      // Force the branch to come from the remote checkpoint, keeping only the device key.
      if(sealed) for(const name of ["branches","meta"]) tx.objectStore(name).clear();
      await new Promise<void>((resolve,reject)=>{ tx.oncomplete=()=>resolve(); tx.onabort=()=>reject(tx.error); });
      db.close();
      return keys.result.map(row=>row.key.extractable);
    },sealed);
    assert.deepEqual(extractable,[false]);
    await other.close();
    await signIn("alice");
    const again=await reopen();
    if(sealed) {
      await button(again,"Open recovery copy").click();
      await button(again,"Save a separate copy").waitFor();
      assert.equal((await texts(again))[0],canary);
      await button(again,"Discard").click();
      await again.getByRole("dialog",{name:"Discard these edits?"}).getByRole("button",{name:"Discard",exact:true}).click();
      await again.locator(".recovery-prompt").waitFor({state:"detached"});
    }
    await saved(again);
    if(!sealed) assert.equal(server.stored(id).list()[0].text,canary);
    else assert.equal(room.store.row.rev,0);
    await t.waitFor(async()=>assert.deepEqual(await list(again),[]));
    assert.ok(!JSON.stringify([logs,server.problems]).includes(canary));
    await well(again);
  });

  await t.test("a v2 journal survives upgrade, including old encrypted unsent edits",async t=>{
    const {person,well}=await setup(t,browser);
    const page=await person("alice");
    await page.locator("#liveShare").click();
    await button(page,"Start an empty one").waitFor();
    const result=await page.evaluate(async()=>{
      const path=performance.getEntriesByType("resource").find(e=>e.name.includes("/live-journal."))!.name;
      const {journal}=await import(path);
      const room=crypto.randomUUID(), secret=crypto.getRandomValues(new Uint8Array(32)), encoder=new TextEncoder(), additionalData=encoder.encode(room);
      const key=await crypto.subtle.importKey("raw",secret,"AES-GCM",false,["encrypt"]);
      const digest=await crypto.subtle.digest("SHA-256",new Uint8Array([...secret,...additionalData]));
      const name=Array.from(new Uint8Array(digest),b=>b.toString(16).padStart(2,"0")).join("");
      const head=encoder.encode(JSON.stringify({note:{text:"old draft"}})), plain=new Uint8Array(4+head.length);
      new DataView(plain.buffer).setUint32(0,head.length);
      plain.set(head,4);
      const iv=crypto.getRandomValues(new Uint8Array(12)), bytes=await crypto.subtle.encrypt({name:"AES-GCM",iv,additionalData},key,plain);
      await new Promise<void>((resolve,reject)=>{
        const opening=indexedDB.open("maktab-live",2);
        opening.onupgradeneeded=()=>opening.result.createObjectStore("edits",{autoIncrement:true}).createIndex("name","name");
        opening.onerror=()=>reject(opening.error);
        opening.onsuccess=()=>{
          const tx=opening.result.transaction("edits","readwrite");
          tx.objectStore("edits").add({name,iv,bytes,at:1});
          tx.oncomplete=()=>{ opening.result.close(); resolve(); };
          tx.onabort=()=>reject(tx.error);
        };
      });
      const upgraded=await journal(room,secret);
      return (await upgraded.list()).map((row:any)=>row.value.note.text);
    });
    assert.deepEqual(result,["old draft"]);
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("encrypted recovery and honest save in "+lang,{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:owner,id}=await share("nosos",fixture("Loom Yard.docx"));
    server.grant(id,"bob","editor");
    const page=await person("bob",lang,"nosos","#live/"+id), logs:string[]=[];
    page.on("console",m=>logs.push(m.text()));
    await saved(page);
    const ar=lang==="ar", canary="UNSENT-3791-private.docx", room=server.rooms.get(id);
    const card=page.getByRole("region",{name:ar?"عُثر على تعديلات لم تُرسل":"Unsent edits found"});
    assert.equal(await card.count(),0);
    // Hold the offer until the room refuses this connection.
    await page.evaluate(()=>{ WebSocket.prototype.send=()=>{}; });
    await fields(page).first().fill(canary);
    await page.locator('output[data-state="local"]').waitFor();
    const raw=()=>page.evaluate(async()=>{
      const db=await new Promise<IDBDatabase>((resolve,reject)=>{
        const open=indexedDB.open("maktab-live");
        open.onsuccess=()=>resolve(open.result);
        open.onerror=()=>reject(open.error);
      });
      const stores=Array.from(db.objectStoreNames);
      const rows=await Promise.all(stores.map(store=>new Promise<any[]>((resolve,reject)=>{
        const request=db.transaction(store).objectStore(store).getAll();
        request.onsuccess=()=>resolve(request.result);
        request.onerror=()=>reject(request.error);
      })));
      db.close();
      return {version:db.version,stores,branches:rows[stores.indexOf("branches")]?.length,
        iv:rows.flat().filter(r=>r.bytes).map(r=>Array.from(r.iv)),
        contents:JSON.stringify([rows,localStorage,sessionStorage],(_,v)=>v instanceof ArrayBuffer?new TextDecoder().decode(v):v)};
    });
    const before=await raw();
    assert.ok(!before.contents.includes(canary));
    [...room.sockets].find(s=>s.who==="bob").ws.close(4002);
    await card.waitFor();
    assert.equal(await page.locator("dialog.live-panel > section[role=region] + .live-content").count(),1);
    assert.equal(await page.locator("aside").getByRole("tablist").count(),0);
    assert.equal(await fields(page).first().getAttribute("readonly"),"");
    const after=await raw();
    assert.equal(after.version,4);
    assert.deepEqual(after.stores,["branches","devices","edits","meta"]);
    assert.equal(after.branches,1);
    assert.equal(after.iv[0].length,12);
    assert.notDeepEqual(after.iv[0],before.iv[0]);
    assert.equal((await kept(page)).length,0);
    assert.ok(!after.contents.includes(canary));
    assert.equal(room.store.row.rev,0);
    await page.reload();
    await card.waitFor();
    await page.setViewportSize({width:640,height:400});
    await page.evaluate(light=>{ document.documentElement.dataset.theme=light?"light":"dark"; },ar);
    if(engine===chromium) await page.emulateMedia({forcedColors:"active",reducedMotion:"reduce"});
    assert.equal(await card.evaluate(el=>getComputedStyle(el).direction),ar?"rtl":"ltr");
    assert.ok(await card.evaluate(el=>el.scrollWidth<=el.clientWidth));
    await card.getByRole("button",{name:ar?"فتح نسخة الاسترداد":"Open recovery copy"}).press("Enter");
    await card.getByRole("button",{name:ar?"حفظ نسخة مستقلة":"Save a separate copy"}).waitFor();
    assert.equal((await texts(page))[0],canary);
    const save=card.getByRole("button",{name:ar?"حفظ نسخة مستقلة":"Save a separate copy"});
    await page.evaluate(()=>{ (window as any).showSaveFilePicker=async()=>{throw new DOMException("cancel","AbortError");}; });
    await save.click();
    await card.getByRole("status").filter({hasText:ar?"التنزيل متاح":"Download offered"}).waitFor();
    assert.equal((await raw()).branches,1);
    const discard=card.getByRole("button",{name:ar?"تجاهل":"Discard",exact:true});
    await discard.press("Enter");
    const confirm=page.getByRole("dialog",{name:ar?"هل تريد تجاهل هذه التعديلات؟":"Discard these edits?"});
    await confirm.waitFor();
    assert.ok(await confirm.evaluate(el=>{
      const box=el.getBoundingClientRect();
      return Math.abs(box.x+box.width/2-innerWidth/2)<2 && Math.abs(box.y+box.height/2-innerHeight/2)<2;
    }));
    await page.keyboard.press("Escape");
    await confirm.waitFor({state:"hidden"});
    assert.ok(await discard.evaluate(el=>el===document.activeElement));
    assert.equal((await raw()).branches,1);
    if(ar) {
      await discard.press("Enter");
      await confirm.getByRole("button",{name:"تجاهل",exact:true}).click();
    } else {
      await page.evaluate(()=>{ (window as any).showSaveFilePicker=undefined; });
      const downloading=page.waitForEvent("download");
      await save.click();
      const stream=await (await downloading).createReadStream(), chunks=[];
      for await(const chunk of stream) chunks.push(chunk);
      assert.equal(JSON.parse(Buffer.concat(chunks).toString()).nodes[0].text,canary);
      assert.equal((await raw()).branches,1);
      await card.getByRole("button",{name:"I have the copy"}).click();
    }
    await card.waitFor({state:"detached"});
    assert.equal((await raw()).branches,0);
    assert.equal(room.store.row.rev,0);
    assert.ok(!JSON.stringify([logs,server.problems]).includes(canary));
    await well(owner,page);
  });

  for(const lang of ["en","ar"]) await t.test("signing out waits for work that could be lost, and ends nothing for others, in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx"));
    await first.close();
    server.grant(id,"bob","editor");
    const alice=await person("alice",lang,"nosos","#live/"+id), bob=await person("bob","en","nosos","#live/"+id);
    await same(server,id,[alice,bob]);
    const out=button(alice,ar?"تسجيل الخروج":"Sign out"), alert=alice.locator(".live-message"), path=server.origin+"/v1/live/signout";
    const signin=alice.locator('dialog a[href="/v1/live/login"]');
    const said=(en:string,arabic:string)=>alert.filter({hasText:ar?arabic:en}).waitFor();
    let asked=0;
    alice.on("request",req=>{ if(req.url()===path) asked++; });
    assert.equal(await out.getAttribute("title"),ar?"تسجيل الخروج":"Sign out");
    await alice.evaluate(()=>{ (globalThis as any).sameTab=true; });

    // An edit that the room has not confirmed would go with the account.
    server.offline("alice");
    await alice.locator('output[data-state="offline"]').waitFor();
    await fields(alice).first().focus();
    await alice.keyboard.type("x");
    await t.waitFor(async()=>assert.equal((await kept(alice)).length,1));
    await out.click();
    await said("The document is not fully saved yet.","لم يكتمل حفظ المستند بعد.");
    assert.equal((await kept(alice)).length,1);
    server.online("alice");
    await alice.evaluate(()=>window.dispatchEvent(new Event("online")));
    assert.match((await same(server,id,[alice,bob]))[0],/x/);

    const comment=alice.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true});
    await comment.fill("not sent");
    await out.click();
    await said("Send or clear the comment","أرسل التعليق");
    assert.equal(await comment.inputValue(),"not sent");
    await comment.fill("");

    const second=await alice.context().newPage();
    await second.goto(server.origin+"/"+lang+"/nosos#live/"+id);
    await saved(second);
    await out.click();
    await said("open in another tab","علامة تبويب أخرى");
    await second.close();
    await alice.waitForFunction(async()=>(await navigator.locks.query()).held!.filter(({name})=>name==="live-room").length===1);
    assert.equal(asked,0);

    // Refused by the server: still signed in, and back in the room.
    await alice.route(path,route=>route.fulfill({status:403,json:{error:"denied"}}),{times:1});
    await out.focus();
    await alice.keyboard.press("Enter");
    await said("You may still be signed in.","ربما لا تزال مسجّل الدخول.");
    assert.equal(asked,1);
    await saved(alice);
    assert.ok(await out.evaluate(el=>el===document.activeElement));
    await fields(alice).first().fill("written after the refusal");
    assert.equal((await same(server,id,[alice,bob]))[0],"written after the refusal");

    await out.click();
    await said("You are signed out of Maktab in this browser. You may still be signed in with your identity provider.",
      "سُجّل خروجك من مكتب في هذا المتصفح. قد تظل مسجّل الدخول لدى مزوّد الهوية.");
    assert.equal(asked,2);
    assert.ok(await signin.evaluate(el=>el===document.activeElement));
    assert.equal(await out.count(),0);
    assert.equal(await fields(alice).count(),0);
    assert.equal(await alice.locator("dialog > header output").innerText(),"");
    assert.equal(await alice.locator("#liveShare").textContent(),ar?"مشاركة":"Share");
    assert.equal(new URL(alice.url()).hash,"");
    // The cookie stays, because a newer one could be there by now. It is worth nothing.
    assert.deepEqual((await alice.context().cookies(server.origin)).map(({value})=>value),["alice"]);
    assert.equal(await alice.evaluate(async()=>(await fetch("/v1/live")).status),401);
    assert.ok(await alice.evaluate(()=>(globalThis as any).sameTab),"the document behind the panel was not reloaded");
    await fields(bob).first().fill("bob goes on");
    assert.equal((await same(server,id,[bob]))[0],"bob goes on");

    // Signed out somewhere else: nothing is claimed that did not happen here.
    server.signIn("alice");
    await alice.context().addCookies([{name:"who",value:"alice",url:server.origin}]);
    await alice.keyboard.press("Escape");
    await alice.locator("#liveShare").click();
    await out.waitFor();
    assert.equal(await signin.isVisible(),false);
    await alice.context().clearCookies();
    await out.click();
    await said("You were already signed out.","كنت قد سجّلت الخروج من قبل.");
    await signin.waitFor();
    assert.equal(asked,2);
    await well(alice,bob);
  });

  for(const lang of ["en","ar"]) await t.test("a document that is opened during a sign-out waits for its end, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx"));
    await first.close();
    const alice=await person("alice",lang,"nosos","#live/"+id), out=button(alice,ar?"تسجيل الخروج":"Sign out");
    await saved(alice);
    const said=(page:Page,en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const beside=async()=>{
      const page=await alice.context().newPage(), asked:string[]=[];
      page.setDefaultTimeout(15000);
      page.on("request",req=>{ const {pathname}=new URL(req.url()); if(pathname.startsWith("/v1/")) asked.push(pathname); });
      await page.goto(server.origin+"/"+lang+"/nosos#live/"+id);
      await said(page,"Another tab is signing out. Waiting for it…","في الانتظار…");
      await rooms(page,"shared","pending",1);
      assert.deepEqual(asked,[],"nothing is asked before the sign-out is over");
      assert.equal(await fields(page).count(),0);
      return page;
    };

    // The server refuses: both go on, and what they write is stored.
    let held=await holdLogout(alice);
    await out.click();
    await rooms(alice,"exclusive","held",1);
    const second=await beside();
    await (await held.route).fulfill({status:403,json:{error:"denied"}});
    await said(alice,"You may still be signed in.","ربما لا تزال مسجّل الدخول.");
    await Promise.all([saved(alice),saved(second)]);
    await fields(second).first().fill("written beside");
    assert.equal((await same(server,id,[alice,second]))[0],"written beside");
    await out.click();
    await said(alice,"open in another tab","علامة تبويب أخرى");
    await second.close();
    await rooms(alice,"shared","held",1);

    // The server agrees: whoever waited never had anything to write in.
    held=await holdLogout(alice);
    await out.click();
    await rooms(alice,"exclusive","held",1);
    const third=await beside();
    await (await held.route).continue();
    await said(alice,"You are signed out of Maktab","سُجّل خروجك من مكتب");
    await said(third,"You have no access to this document.","لا تملك صلاحية الوصول");
    await third.locator('dialog a[href="/v1/live/login"]').waitFor();
    assert.equal(await fields(third).count(),0);
    assert.deepEqual(await kept(third),[]);
    assert.equal(server.stored(id).list().find((n:any)=>n.kind==="paragraph").text,"written beside");
    await well(alice,third);
  });

  await t.test("signing out waits for a document that another tab has begun to open",{timeout:60000},async t=>{
    const {server,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    const second=await alice.context().newPage(), out=button(alice,"Sign out");
    let asked=0, arrived:(route:Route)=>void=()=>{};
    const held=new Promise<Route>(resolve=>{ arrived=resolve; });
    alice.on("request",req=>{ if(req.url().endsWith("/v1/live/signout")) asked++; });
    await second.route("**/v1/live/*/room",route=>arrived(route),{times:1});
    await second.goto(server.origin+"/en/nosos#live/"+id);
    const room=await held;
    await out.click();
    await alice.locator(".live-message").filter({hasText:"open in another tab"}).waitFor();
    assert.equal(asked,0);
    await room.continue();
    await saved(second);
    await fields(second).first().fill("opened in time");
    assert.equal((await same(server,id,[alice,second]))[0],"opened in time");
    assert.equal(asked,0);
    await well(alice,second);
  });

  for(const lang of ["en","ar"]) await t.test("edits survive a sign-out that takes effect after its answer was lost, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx"));
    await first.close();
    const alice=await person("alice",lang,"nosos","#live/"+id), late=ar?"كُتب بعد الخروج المتأخر":"written after the late sign-out";
    await saved(alice);
    const said=(en:string,arabic:string)=>alice.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const stored=()=>server.stored(id).list().find((n:any)=>n.kind==="paragraph").text;
    const before=stored();
    let asked=0;
    await alice.route("**/v1/live/signout",route=>{ asked++; return route.abort(); });
    await button(alice,ar?"تسجيل الخروج":"Sign out").click();
    await said("The server has not confirmed the sign-out. Editing is paused here","لم يؤكد الخادم تسجيل الخروج. التحرير متوقف هنا");
    assert.equal(asked,2);
    assert.equal(await fields(alice).first().getAttribute("readonly"),"");
    // What is paused is not called saved any more. So the next time that it is, it is open again.
    const status=alice.locator("dialog output").first();
    assert.deepEqual([await status.textContent(),await status.getAttribute("data-state")],[ar?"مغلق":"Closed",null]);
    await button(alice,ar?"إعادة محاولة تسجيل الخروج":"Try to sign out again").waitFor();
    await button(alice,ar?"فتح المستند من جديد":"Open the document again").click();
    await saved(alice);

    // Only now one of the lost requests arrives. The room refuses the next edit.
    server.signOut("alice");
    await fields(alice).first().fill(late);
    await said("You are signed out.","سُجّل خروجك.");
    await said("Your unsent edits are kept on this device","محفوظة على هذا الجهاز");
    const rows=await kept(alice);
    assert.ok(rows.length>0);
    assert.ok(!rows.join().includes(late));
    assert.equal(stored(),before);
    assert.equal((await texts(alice))[0],late);
    assert.equal(await warns(alice),false);

    // What she wrote is still on the screen. It is not for whoever opens the panel next.
    const page=alice.locator("dialog .live-content"), show=button(alice,ar?"إظهار ما كان يُكتب":"Show what was being written");
    const beCalled=(value:string)=>alice.context().addCookies([{name:"who",value,url:server.origin}]);
    const reopen=async()=>{
      await alice.evaluate(()=>{ document.querySelector(".live-content")!.closest("dialog")!.close(); });
      await alice.locator("#liveShare").click();
      await show.waitFor();
    };
    await beCalled("carol");
    await reopen();
    assert.equal(await page.isVisible(),false);
    await show.click();
    await said("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    assert.equal(await page.isVisible(),false);
    await button(alice,ar?"فتح المستند من جديد":"Open the document again").waitFor();
    server.signIn("alice");
    await beCalled("alice");
    await show.click();
    await page.waitFor();
    assert.equal((await texts(alice))[0],late);
    server.signOut("alice");
    await button(alice,ar?"فتح المستند من جديد":"Open the document again").click();
    await said("Sign in, then try again.","سجّل الدخول ثم أعد المحاولة.");
    assert.equal((await kept(alice)).length,rows.length);

    // Somebody else at the same device is refused. That is no reason to delete the edits of Alice.
    await alice.context().addCookies([{name:"who",value:"carol",url:server.origin}]);
    await alice.reload();
    await said("You have no access to this document.","لا تملك صلاحية الوصول");
    assert.equal((await kept(alice)).length,rows.length);

    server.signIn("alice");
    await alice.context().addCookies([{name:"who",value:"alice",url:server.origin}]);
    await button(alice,ar?"إعادة المحاولة":"Try again").click();
    assert.equal((await same(server,id,[alice]))[0],late);
    await t.waitFor(async()=>assert.deepEqual(await kept(alice),[]));
    await well(alice);
  });

  for(const how of ["missing","query","exclusive"]) await t.test("nobody signs out when the locks between tabs fail: "+how,{timeout:60000},async t=>{
    const {server,share,well}=await setup(t,browser);
    const {page,id}=await share("nosos",fixture("Loom Yard.docx"));
    await page.addInitScript(how=>{
      if(how==="missing") return void Object.defineProperty(Navigator.prototype,"locks",{configurable:true,value:undefined});
      const refused=()=>Promise.reject(new DOMException("refused","SecurityError")), proto=LockManager.prototype as any, request=proto.request;
      if(how==="query") proto.query=refused;
      else proto.request=function(name:string,...rest:any[]){ return name==="live-room" && rest[0]?.mode!=="shared"?refused():request.call(this,name,...rest); };
    },how);
    let asked=0;
    page.on("request",req=>{ if(req.url().endsWith("/v1/live/signout")) asked++; });
    await page.reload();
    await saved(page);
    await button(page,"Sign out").click();
    await page.locator(".live-message").filter({hasText:"You are still signed in. Update the browser, then sign out."}).waitFor();
    assert.equal(asked,0);
    await saved(page);
    await fields(page).first().fill("still open");
    assert.equal((await same(server,id,[page]))[0],"still open");
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("a tab that other tabs cannot see opens nothing, in "+lang,{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx"));
    await first.close();
    const page=await person("alice",lang);
    await page.addInitScript(()=>{
      const proto=LockManager.prototype as any, request=proto.request;
      (globalThis as any).refuse=true;
      proto.request=function(name:string,...rest:any[]){
        return name==="live-room" && (globalThis as any).refuse?Promise.reject(new DOMException("refused","SecurityError")):request.call(this,name,...rest);
      };
    });
    const asked:string[]=[];
    page.on("request",req=>{ if(req.url().endsWith("/room")) asked.push(req.url()); });
    await page.goto(server.origin+"/"+lang+"/nosos?again#live/"+id);
    await page.locator(".live-message").filter({hasText:ar?"تعذّر على علامة التبويب هذه حجز مكان":"could not reserve a place for the document"}).waitFor();
    assert.deepEqual(asked,[]);
    assert.equal(await fields(page).count(),0);
    await page.evaluate(()=>{ (globalThis as any).refuse=false; });
    await button(page,ar?"إعادة المحاولة":"Try again").click();
    await saved(page);
    await well(page);
  });

  for(const lang of ["en","ar"]) for(const how of ["fails","stalls","is called an abort"]) await t.test("a refused sign-out offers the way back when opening again "+how+", in "+lang,{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx"));
    await first.close();
    const page=await person("alice",lang,"nosos","#live/"+id), room="**/v1/live/*/room";
    await saved(page);
    const back=button(page,ar?"فتح المستند من جديد":"Open the document again"), message=page.locator(".live-message");
    // A server that does not answer is given up on sooner here.
    await page.evaluate(()=>{ const real=AbortSignal.timeout.bind(AbortSignal); AbortSignal.timeout=ms=>real(Math.min(ms,2000)); });
    await page.route("**/v1/live/signout",route=>route.fulfill({status:403,json:{error:"denied"}}),{times:1});
    let asked=0;
    await page.route(room,route=>{ asked++; return how==="stalls"?undefined:route.abort(); });
    // That is what some browsers say when the connection or the time ends, and nobody has asked for it here.
    if(how==="is called an abort") await page.evaluate(()=>{
      const real=globalThis.fetch;
      globalThis.fetch=(...request)=>real(...request).catch(error=>{ throw String(request[0]).endsWith("/room")?new DOMException("","AbortError"):error; });
    });
    await button(page,ar?"تسجيل الخروج":"Sign out").click();
    await message.filter({hasText:ar?"ربما لا تزال مسجّل الدخول.":"You may still be signed in."}).waitFor();
    await back.waitFor();
    assert.equal(asked,1);
    assert.equal(await page.locator("dialog .live-content").evaluate((el:HTMLElement)=>el.inert),false);
    assert.equal(await fields(page).first().getAttribute("readonly"),"");
    // The way back is still there after another try that fails.
    await back.click();
    await t.waitFor(()=>assert.equal(asked,2),{timeout:5000});
    await message.filter({hasText:ar?"تعذّر إكمال الطلب.":"That did not work."}).waitFor();
    await back.waitFor();
    await page.unroute(room);
    await back.click();
    await saved(page);
    await fields(page).first().fill("back again");
    assert.equal((await same(server,id,[page]))[0],"back again");
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("the refusal of an older sign-in deletes nothing of another tab, in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx"));
    await first.close();
    const old=await person("alice",lang,"nosos","#live/"+id);
    await saved(old);
    // Out and in again with the same account. Only then the second tab opens the document.
    server.renew("alice");
    const fresh=await old.context().newPage();
    fresh.setDefaultTimeout(15000);
    await fresh.goto(server.origin+"/"+lang+"/nosos#live/"+id);
    await saved(fresh);
    await fresh.evaluate(()=>{ WebSocket.prototype.send=()=>{}; });
    await fields(fresh).nth(1).fill("waiting in the other tab");
    await fresh.locator('output[data-state="local"]').waitFor();
    const before=(await kept(fresh)).length;
    assert.ok(before>0);
    await fields(old).first().fill("refused in the old tab");
    await old.locator(".live-message").filter({hasText:ar?"كان الاتصال تابعًا لتسجيل دخول سابق.":"The connection belonged to an earlier sign-in."}).waitFor();
    assert.ok((await kept(old)).length>before,"the rows of both tabs are there");
    await button(old,ar?"فتح المستند من جديد":"Open the document again").click();
    await saved(old);
    await fresh.reload();
    const now=await same(server,id,[old,fresh]);
    assert.deepEqual(now.slice(0,2),["refused in the old tab","waiting in the other tab"]);
    await t.waitFor(async()=>assert.deepEqual(await kept(old),[]));
    await well(old,fresh);
  });

  await t.test("an edit that the device could not store while access was checked is sent later",{timeout:60000},async t=>{
    const {server,share,well}=await setup(t,browser);
    const {page,id}=await share("nosos",fixture("Loom Yard.docx"));
    const card=page.getByRole("region",{name:"Unsent work in this tab"});
    await page.evaluate(()=>{
      const add=IDBObjectStore.prototype.add, encrypt=SubtleCrypto.prototype.encrypt, state=globalThis as any;
      const gate=new Promise<void>(resolve=>{ state.release=resolve; });
      state.full=true;
      IDBObjectStore.prototype.add=function(...args){
        if(this.name==="edits" && state.full) throw new DOMException("full","QuotaExceededError");
        return add.apply(this,args);
      };
      SubtleCrypto.prototype.encrypt=async function(...args){ await gate; return encrypt.apply(this,args); };
    });
    await fields(page).first().fill("neither stored nor sent");
    server.signOut("alice");
    [...server.rooms.get(id).sockets].find((s:any)=>s.who==="alice").ws.close(4003);
    await page.locator('output[data-state="revoked"]').waitFor();
    assert.equal(await warns(page),true);
    await page.evaluate(()=>(globalThis as any).release());
    await card.getByText("were not sent: 1.").waitFor();
    assert.deepEqual(await kept(page),[]);
    assert.equal(await warns(page),true);
    server.signIn("alice");
    await page.evaluate(()=>{ (globalThis as any).full=false; });
    await button(page,"Open the document again").click();
    assert.equal((await same(server,id,[page]))[0],"neither stored nor sent");
    await card.waitFor({state:"detached"});
    assert.equal(await warns(page),false);
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("everything that waits in the page comes back for its writer only, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","carol"]) server.grant(id,name,"commenter");
    const page=await person("dave",lang,"nosos","#live/"+id);
    await same(server,id,[alice,page]);
    const words={comment:ar?"علّق على التحديد":"Comment on the selection",send:ar?"تعليق":"Comment",suggest:ar?"اقتراح كلمات أخرى":"Suggest other words",
      text:ar?"النص المقترح":"Suggested text",reply:ar?"اكتب ردًا":"Write a reply",answer:ar?"رد":"Reply",open:ar?"فتح المستند من جديد":"Open the document again",
      save:ar?"حفظ نسخة مستقلة":"Save a separate copy"};
    const comment=page.getByPlaceholder(words.comment,{exact:true}), message=page.locator(".live-message");
    const card=page.getByRole("region",{name:ar?"عمل لم يُرسل في علامة التبويب هذه":"Unsent work in this tab"});
    const select=(p:Page,nth:number,end:number)=>fields(p).nth(nth).evaluate((area:HTMLTextAreaElement,end)=>{ area.focus(); area.setSelectionRange(0,end); area.dispatchEvent(new Event("select")); },end);
    const said=(en:string,arabic:string)=>message.filter({hasText:ar?arabic:en}).waitFor();
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    await select(alice,0,4);
    await alice.getByPlaceholder("Comment on the selection").fill("a thread");
    await button(alice,"Comment").click();
    await page.locator("article").getByText("a thread").waitFor();

    server.offline("dave");
    await page.locator('output[data-state="offline"]').waitFor();
    const cleared=()=>page.waitForFunction(name=>!(document.querySelector('[placeholder="'+name+'"]') as HTMLInputElement).value,words.comment);
    await select(page,1,4);
    await comment.fill("canary one");
    await button(page,words.send).click();
    await cleared();
    await select(page,1,4);
    await page.getByLabel(words.suggest).check();
    await page.getByLabel(words.text).fill("canary words");
    await comment.fill("canary two");
    await button(page,words.send).click();
    await cleared();
    await page.getByPlaceholder(words.reply).fill("canary reply");
    await button(page,words.answer).click();
    await comment.fill("canary draft");
    server.signOut("dave");
    server.online("dave");
    await page.evaluate(()=>window.dispatchEvent(new Event("online")));
    await said("You are signed out.","سُجّل خروجك.");
    await card.getByText(ar?"لم تُرسل: 4.":"were not sent: 4.").waitFor();
    assert.equal(await warns(page),true);
    const hidden=async()=>assert.doesNotMatch(await page.locator("dialog.live-panel").evaluate(el=>el.textContent+[...el.querySelectorAll("input,textarea")].map(field=>(field as HTMLInputElement).value).join()),/canary/);
    await hidden();
    const denied=async()=>{
      await card.getByRole("button",{name:words.save}).click();
      await card.locator('output[data-state="error"]').filter({hasText:ar?"سجّل الدخول بالحساب الذي كتب هذا":"Sign in with the account that wrote this"}).waitFor();
    };
    await denied();

    // Somebody else signs in: the page of the one before goes, and its work is neither shown nor sent.
    await beCalled("carol");
    await page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    await t.waitFor(async()=>assert.equal(await fields(page).count(),0),{timeout:5000});
    await button(page,words.open).click();
    await saved(page);
    assert.equal(await comment.inputValue(),"");
    await hidden();
    await denied();
    assert.equal(server.stored(id).threads().length,1);

    // The same account again. All of it arrives as it was written, and the draft is still a draft.
    server.signIn("dave");
    await beCalled("dave");
    [...server.rooms.get(id).sockets].find((s:any)=>s.who==="carol").ws.close(4003);
    await said("Another account is signed in now.","سُجّل الدخول الآن بحساب آخر.");
    await button(page,words.open).click();
    await saved(page);
    await card.waitFor({state:"detached"});
    const threads=server.stored(id).threads();
    assert.equal(threads.length,3);
    assert.deepEqual(threads.find((item:any)=>item.text==="a thread").replies.map((item:any)=>item.text),["canary reply"]);
    assert.equal(threads.find((item:any)=>item.text==="canary one").suggestion,undefined);
    assert.equal(threads.find((item:any)=>item.text==="canary two").suggestion,"canary words");
    assert.equal(await comment.inputValue(),"canary draft");
    assert.equal(await warns(page),true);
    await comment.fill("");
    assert.equal(await warns(page),false);
    await well(alice,page);
  });

  await t.test("only a refusal that names the account deletes its edits",{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    server.grant(id,"bob","editor");
    const bob=await person("bob","en","nosos","#live/"+id), room="**/v1/live/"+id+"/room", message=bob.locator(".live-message");
    const refuse=()=>[...server.rooms.get(id).sockets].find((s:any)=>s.who==="bob").ws.close(4003);
    const unsure=()=>message.filter({hasText:"Your access could not be checked."}).waitFor();
    const draft=async(text:string)=>{
      await saved(bob);
      await bob.evaluate(()=>{ WebSocket.prototype.send=()=>{}; });
      await fields(bob).first().fill(text);
      await t.waitFor(async()=>assert.equal((await kept(bob)).length,1));
    };

    // The session ends while access is checked, and is there again right after it. The answer was for nobody.
    await draft("still wanted");
    await bob.route(room,route=>route.fulfill({status:403,json:{error:"denied"}}),{times:1});
    refuse();
    await unsure();
    assert.equal((await kept(bob)).length,1);
    await bob.reload();
    assert.equal((await same(server,id,[alice,bob]))[0],"still wanted");

    // An older server never says whom it refuses. The edits stay until one does, and nobody sees them.
    await draft("no longer allowed");
    server.older(true);
    delete server.rooms.get(id).store.row.policy.grants.bob;
    refuse();
    await unsure();
    assert.equal((await kept(bob)).length,1);
    const denied=()=>message.filter({hasText:"You have no access to this document."}).waitFor();
    await bob.reload();
    await denied();
    assert.equal((await kept(bob)).length,1);
    assert.equal(await fields(bob).count(),0);
    server.older(false);
    await bob.reload();
    await denied();
    await t.waitFor(async()=>assert.deepEqual(await kept(bob),[]));
    assert.equal((await same(server,id,[alice]))[0],"still wanted");
    await well(alice,bob);
  });

  for(const lang of ["en","ar"]) for(const how of ["role","generation","access"]) await t.test("a confirmed loss of "+how+" ends the edits that were not sent, in "+lang,{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    server.grant(id,"bob","editor");
    const bob=await person("bob",lang,"nosos","#live/"+id), {store,sockets}=server.rooms.get(id);
    const before=await same(server,id,[alice,bob]);
    const comment=bob.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true});
    const card=bob.getByRole("region",{name:ar?"عمل لم يُرسل في علامة التبويب هذه":"Unsent work in this tab"});
    const said=(en:string,arabic:string)=>bob.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    await bob.evaluate(()=>{ (globalThis as any).send=WebSocket.prototype.send; WebSocket.prototype.send=()=>{}; });
    await fields(bob).first().fill("an unsent edit");
    await fields(bob).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });
    await comment.fill("an unsent comment");
    await button(bob,ar?"تعليق":"Comment").click();
    await t.waitFor(async()=>assert.equal((await kept(bob)).length,2));

    if(how==="role") server.grant(id,"bob","commenter");
    // As after access that was taken away and given again meanwhile.
    else if(how==="generation") store.envelopes.delete("bob");
    else delete store.row.policy.grants.bob;
    [...sockets].find((s:any)=>s.who==="bob").ws.close(4003);
    if(how==="role") {
      await said("You can no longer edit this document. Edits that were not sent are deleted.","لم يعد بإمكانك تعديل هذا المستند. حُذفت التعديلات التي لم تُرسل.");
      // The comment is still theirs to make.
      await card.getByText(ar?"لم تُرسل: 1.":"were not sent: 1.").waitFor();
      assert.deepEqual(await kept(bob),[]);
      await bob.evaluate(()=>{ WebSocket.prototype.send=(globalThis as any).send; });
      await button(bob,ar?"فتح المستند من جديد":"Open the document again").click();
      await saved(bob);
      await card.waitFor({state:"detached"});
      assert.deepEqual(server.stored(id).threads().map((item:any)=>item.text),["an unsent comment"]);
    } else {
      await said("Changes that were not sent and are deleted now: 2.","تغييرات لم تُرسل وحُذفت الآن: 2.");
      assert.deepEqual(await kept(bob),[]);
      assert.equal(await card.count(),0);
      assert.equal(await warns(bob),false);
      assert.equal(server.stored(id).threads().length,0);
    }
    assert.deepEqual(await same(server,id,[alice]),before);
    await well(alice,bob);
  });

  for(const lang of ["en","ar"]) for(const how of ["role","access"]) await t.test("edits that the device did not delete when "+how+" ended are not said to be gone, in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["bob","carol"]) server.grant(id,name,"editor");
    const bob=await person("bob",lang,"nosos","#live/"+id), {store,sockets}=server.rooms.get(id), before=await same(server,id,[alice,bob]), {rev}=store.row;
    const line=bob.locator(".live-message"), told=line.filter({hasText:ar?"تعذّر حذف التعديلات التي لم تُرسل من هذا الجهاز.":"edits that were not sent could not be deleted from this device."});
    const gone=line.filter({hasText:ar?"لم يعد من الممكن استعادته.":"can no longer be restored."}), become=(value:string)=>bob.context().addCookies([{name:"who",value,url:server.origin}]);
    await bob.evaluate(()=>{
      (globalThis as any).send=WebSocket.prototype.send;
      WebSocket.prototype.send=()=>{};
      // The database takes back whatever would delete a row.
      const real=IDBCursor.prototype.delete;
      IDBCursor.prototype.delete=function() {
        const asked=real.call(this), {source}=this;
        if((source instanceof IDBIndex?source.objectStore:source).name==="edits") asked.addEventListener("success",()=>asked.transaction!.abort());
        return asked;
      };
    });
    await fields(bob).first().fill("canary of bob");
    await t.waitFor(async()=>assert.equal((await kept(bob)).length,1));
    const rows=await kept(bob);
    if(how==="role") server.grant(id,"bob","commenter"); else delete store.row.policy.grants.bob;
    [...sockets].find((s:any)=>s.who==="bob").ws.close(4003);
    await told.waitFor();
    assert.doesNotMatch((await line.textContent())!,ar?/المحذوف الآن|حُذفت الآن/:/deleted now/i);
    assert.deepEqual(await kept(bob),rows);

    // Carol has the browser now. She neither sees that nor ends it.
    await become("carol");
    await bob.evaluate(()=>{ WebSocket.prototype.send=(globalThis as any).send; });
    await button(bob,ar?"فتح المستند من جديد":"Open the document again").click();
    await saved(bob);
    assert.deepEqual(await same(server,id,[alice,bob]),before);
    await concealed(bob);
    assert.deepEqual([await kept(bob),await told.count(),await gone.count()],[rows,0,0]);

    // For Bob the room is asked again, and this time the device does it.
    await become("bob");
    await bob.reload();
    await gone.waitFor();
    await t.waitFor(async()=>assert.deepEqual(await kept(bob),[]));
    assert.deepEqual([await same(server,id,[alice]),store.row.rev],[before,rev]);
    await well(alice,bob);
  });

  for(const lang of ["en","ar"]) for(const how of ["live","reduced","ended"]) for(const some of [true,false]) await t.test("a device that cannot be read is not said to have "+(some?"edits":"nothing")+" or to have deleted it, "+how+", in "+lang,{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    server.grant(id,"bob","editor");
    const bob=await person("bob",lang,"nosos","#live/"+id), {store,sockets}=server.rooms.get(id), before=await same(server,id,[alice,bob]);
    const line=bob.locator(".live-message"), says=(en:string,arabic:string)=>line.filter({hasText:ar?arabic:en});
    const gone=says("can no longer be restored.","لم يعد من الممكن استعادته.");
    if(some) {
      await bob.evaluate(()=>{ (globalThis as any).send=WebSocket.prototype.send; WebSocket.prototype.send=()=>{}; });
      await fields(bob).first().fill("canary of bob");
      await t.waitFor(async()=>assert.equal((await kept(bob)).length,1));
    }
    const rows=await kept(bob);
    await bob.evaluate(()=>{
      const state=globalThis as any, real=IDBDatabase.prototype.transaction;
      if(state.send) WebSocket.prototype.send=state.send;
      // Neither what is there nor whether anything is can be read.
      IDBDatabase.prototype.transaction=function(names:any,...rest:any[]) {
        if(Array.isArray(names) && names.includes("edits")) throw new DOMException("broken","UnknownError");
        return (real as any).call(this,names,...rest);
      };
    });
    if(how==="ended") delete store.row.policy.grants.bob; else server.grant(id,"bob","commenter");
    [...sockets].find((s:any)=>s.who==="bob").ws.close(how==="live"?4001:4003);
    await says("It could not be checked whether this device still has edits that were not sent.","تعذّر التحقق مما إذا كانت على هذا الجهاز تعديلات لم تُرسل.").waitFor();
    assert.deepEqual([await says("They are still there","ما زالت محفوظة عليه").count(),await says("eleted now","المحذوف الآن").count(),await says("are deleted now","وحُذفت الآن").count()],[0,0,0]);
    assert.deepEqual(await kept(bob),rows);

    // The next visit asks the room again, and this time the device can tell.
    await bob.reload();
    if(some) await gone.waitFor();
    else {
      if(how==="ended") await says("You have no access to this document.","لا تملك صلاحية الوصول إلى هذا المستند.").waitFor(); else await saved(bob);
      assert.equal(await gone.count(),0);
    }
    await t.waitFor(async()=>assert.deepEqual(await kept(bob),[]));
    assert.deepEqual(await same(server,id,[alice]),before);
    await well(alice,bob);
  });

  for(const lang of ["en","ar"]) await t.test("a queued comment is written for its writer or not at all, in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","carol"]) server.grant(id,name,"commenter");
    const dave=await person("dave",lang,"nosos","#live/"+id), threads=()=>server.stored(id).threads();
    await same(server,id,[alice,dave]);
    const comment=dave.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true}), send=button(dave,ar?"تعليق":"Comment");
    const card=dave.getByRole("region",{name:ar?"عمل لم يُرسل في علامة التبويب هذه":"Unsent work in this tab"});
    const said=(en:string,arabic:string)=>dave.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const beCalled=(value:string)=>dave.context().addCookies([{name:"who",value,url:server.origin}]);
    const write=async(text:string)=>{
      await fields(dave).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });
      await comment.fill(text);
      await send.click();
      await t.waitFor(async()=>assert.equal(await comment.inputValue(),""));
    };
    const queue=async(text:string)=>{
      server.offline("dave");
      await dave.locator('output[data-state="offline"]').waitFor();
      await write(text);
    };
    const back=async()=>{ server.online("dave"); await dave.evaluate(()=>window.dispatchEvent(new Event("online"))); };
    const by=(name:string)=>createHash("sha256").update(id+name).digest("hex").slice(0,12);

    // Carol may comment as well, and signs in after the room was asked and before the comment arrives.
    await queue("canary of dave");
    server.beforeComment(async()=>{ await beCalled("carol"); return "carol"; });
    await back();
    await said("Another account is signed in now.","سُجّل الدخول الآن بحساب آخر.");
    await card.getByText(ar?"لم تُرسل: 1.":"were not sent: 1.").waitFor();
    assert.equal(threads().length,0);
    assert.equal(await warns(dave),true);
    assert.doesNotMatch(await dave.locator("dialog.live-panel").innerText(),/canary/);
    await beCalled("dave");
    await button(dave,ar?"فتح المستند من جديد":"Open the document again").click();
    await saved(dave);
    await card.waitFor({state:"detached"});
    assert.deepEqual(threads().map(({text,actor}:any)=>[text,actor]),[["canary of dave",by("dave")]]);

    // A server that cannot tell gets a comment that failed only on somebody's word, and a new one at once.
    server.older(true);
    await dave.reload();
    await same(server,id,[alice,dave]);
    server.comments("refused");
    await write("looked at first");
    await card.getByText(ar?"في انتظار الإرسال: 1.":"Waiting to be sent: 1.").waitFor();
    server.comments("");
    await card.getByText(ar?"في انتظار الإرسال: 1.":"Waiting to be sent: 1.").waitFor();
    assert.equal(threads().length,1);
    assert.equal(await warns(dave),true);
    await button(dave,ar?"تسجيل الخروج":"Sign out").click();
    await said("Save or discard your unsent edits first","احفظ تعديلاتك التي لم تُرسل");
    await write("written just now");
    await t.waitFor(()=>assert.equal(threads().length,2));
    // The word is for one attempt. After a failure nothing goes out again by itself, also if
    // somebody else has signed in by then, and they cannot send it either.
    const sendNow=card.getByRole("button",{name:ar?"إرسال الآن":"Send now"});
    server.comments("refused");
    let posts=server.posts();
    await sendNow.click();
    await t.waitFor(()=>assert.equal(server.posts(),posts+1));
    await card.getByText(ar?"في انتظار الإرسال: 1.":"Waiting to be sent: 1.").waitFor();
    server.comments("");
    await beCalled("carol");
    await sendNow.click();
    await card.locator('output[data-state="error"]').waitFor();
    // Longer than the pause before a retry.
    await dave.waitForTimeout(2500);
    assert.equal(server.posts(),posts+1);
    assert.equal(threads().length,2);
    await beCalled("dave");
    await sendNow.click();
    await t.waitFor(()=>assert.equal(threads().length,3));
    await card.waitFor({state:"detached"});
    assert.deepEqual(threads().map(({text}:any)=>text),["canary of dave","written just now","looked at first"]);
    // The room took this one, and only the answer was lost. It is not asked about or repeated.
    server.comments("lost");
    posts=server.posts();
    await write("heard without an answer");
    await t.waitFor(()=>assert.equal(threads().length,4));
    await card.waitFor({state:"detached"});
    await dave.waitForTimeout(2500);
    assert.deepEqual([server.posts(),threads().length,await card.count()],[posts+1,4,0]);
    server.comments("");
    await t.waitFor(async()=>assert.equal(await warns(dave),false));
    await well(alice,dave);
  });

  for(const lang of ["en","ar"]) await t.test("work from before a server told accounts apart is for nobody until its writer is certain, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    server.namesakes("dave","erin");
    server.older(true);
    const page=await person("dave",lang,"nosos","#live/"+id), threads=()=>server.stored(id).threads();
    await same(server,id,[alice,page]);
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true}), open=button(page,ar?"فتح المستند من جديد":"Open the document again");
    const card=page.getByRole("region",{name:ar?"عمل لم يُرسل في علامة التبويب هذه":"Unsent work in this tab"}), sendNow=card.getByRole("button",{name:ar?"إرسال الآن":"Send now"});
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const asks=()=>card.getByText(ar?"في انتظار الإرسال: 1.":"Waiting to be sent: 1.").waitFor();
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const close=(who:string,code:number)=>[...server.rooms.get(id).sockets].find((s:any)=>s.who===who).ws.close(code);
    const hidden=async()=>assert.doesNotMatch(await page.locator("dialog.live-panel").evaluate(el=>el.textContent+[...el.querySelectorAll("input,textarea")].map(field=>(field as HTMLInputElement).value).join()),/canary/);
    /** Nobody sees it, and nobody gets a copy of it or sends it. */
    const isolated=async()=>{
      await card.getByText(ar?"لم تُرسل: 2.":"were not sent: 2.").waitFor();
      await hidden();
      assert.equal(await sendNow.count(),0);
      await card.getByRole("button",{name:ar?"حفظ نسخة مستقلة":"Save a separate copy"}).click();
      await card.locator('output[data-state="error"]').filter({hasText:ar?"لا يمكن التأكد من أن الحساب المسجّل دخوله الآن هو الذي كتب هذا":"It cannot be confirmed that the account that is signed in now wrote this"}).waitFor();
      assert.equal(await warns(page),true);
    };

    // One comment that was sent on somebody's word and may have arrived, and one that is being written.
    server.comments("refused");
    await fields(page).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });
    await comment.fill("canary comment");
    await button(page,ar?"تعليق":"Comment").click();
    await t.waitFor(async()=>assert.equal(await comment.inputValue(),""));
    await asks();
    let posts=server.posts();
    await sendNow.click();
    await t.waitFor(()=>assert.equal(server.posts(),posts+1));
    await asks();
    server.comments("");
    posts=server.posts();
    await comment.fill("canary draft");

    // The server learns to tell them apart, and the other one is signed in when the connection returns.
    server.older(false);
    await beCalled("erin");
    close("dave",1001);
    await said("It cannot be confirmed that the account that is signed in now opened this document.","لا يمكن التأكد من أن الحساب المسجّل دخوله الآن هو الذي فتح هذا المستند.");
    assert.equal(await fields(page).count(),0);
    await isolated();
    await open.click();
    await saved(page);
    assert.equal(await comment.inputValue(),"");
    await isolated();
    // Nor is it taken for the work of the one whose name of now is the name from before.
    await beCalled("dave");
    close("erin",4003);
    await said("Another account is signed in now.","سُجّل الدخول الآن بحساب آخر.");
    await open.click();
    await saved(page);
    assert.equal(await comment.inputValue(),"");
    await isolated();
    assert.deepEqual([server.posts(),threads().length],[posts,0]);

    // Nobody else has that name any more. All of it is back, and the comment still waits for a word.
    server.namesakes();
    close("dave",4003);
    await open.click();
    await saved(page);
    assert.equal(await comment.inputValue(),"canary draft");
    for(let i=0;i<2;i++) {
      await asks();
      await page.waitForTimeout(2500);
      assert.equal(server.posts(),posts);
      if(i) break;
      server.offline("dave");
      await page.locator('output[data-state="offline"]').waitFor();
      server.online("dave");
      await page.evaluate(()=>window.dispatchEvent(new Event("online")));
      await saved(page);
    }
    await sendNow.click();
    await card.waitFor({state:"detached"});
    // The card goes when the comment is on its way, which is before the room has it.
    await t.waitFor(()=>assert.deepEqual(threads().map(({text,actor}:any)=>[text,actor]),[["canary comment",createHash("sha256").update(id+"dave").digest("hex").slice(0,12)]]));
    assert.equal(server.posts(),posts+1);
    await comment.fill("");
    // The room has it before this page hears of that.
    await saved(page);
    assert.equal(await warns(page),false);
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) for(const role of ["commenter","editor"]) await t.test("on a server that never tells accounts apart, the work of one "+role+" is not for another of the same name, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar", editor=role==="editor";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,role);
    server.namesakes("dave","erin");
    server.older(true);
    const page=await person("dave",lang,"nosos","#live/"+id), threads=()=>server.stored(id).threads();
    await same(server,id,[alice,page]);
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true}), open=button(page,ar?"فتح المستند من جديد":"Open the document again");
    const card=page.getByRole("region",{name:ar?"عمل لم يُرسل في علامة التبويب هذه":"Unsent work in this tab"}), sendNow=card.getByRole("button",{name:ar?"إرسال الآن":"Send now"});
    const save=card.getByRole("button",{name:ar?"حفظ نسخة مستقلة":"Save a separate copy"});
    const asks=()=>card.getByText(ar?"في انتظار الإرسال: 1.":"Waiting to be sent: 1.").waitFor();
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const hidden=async()=>assert.doesNotMatch(await page.locator("dialog.live-panel").evaluate(el=>el.textContent+[...el.querySelectorAll("input,textarea")].map(field=>(field as HTMLInputElement).value).join()),/canary/);
    const unproven=()=>card.locator('output[data-state="error"]').filter({hasText:ar?"لا يمكن التأكد من أن الحساب المسجّل دخوله الآن هو الذي كتب هذا":"It cannot be confirmed that the account that is signed in now wrote this"}).waitFor();
    /** The session of one ends and the other one is signed in. The page of the one before goes. */
    const replaced=async(from:string,to:string)=>{
      await beCalled(to);
      [...server.rooms.get(id).sockets].find((s:any)=>s.who===from).ws.close(4003);
      await page.locator(".live-message").filter({hasText:ar?"لا يمكن التأكد من أن الحساب المسجّل دخوله الآن هو الذي فتح هذا المستند.":"It cannot be confirmed that the account that is signed in now opened this document."}).waitFor();
      assert.equal(await fields(page).count(),0);
      await isolated();
    };
    /** The comment of an editor is in the journal, under a key of that account. */
    const isolated=async()=>{
      await card.getByText(ar?"لم تُرسل: "+(editor?1:2)+".":"were not sent: "+(editor?1:2)+".").waitFor();
      await hidden();
      assert.equal(await sendNow.count(),0);
      await save.click();
      await unproven();
      assert.equal(await warns(page),true);
    };

    // One comment that was not taken, and one that is being written.
    server.comments("refused");
    await fields(page).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });
    await comment.fill("canary comment");
    await button(page,ar?"تعليق":"Comment").click();
    await asks();
    server.comments("");
    await comment.fill("canary draft");
    const posts=server.posts();
    await replaced("dave","erin");
    await open.click();
    await saved(page);
    assert.equal(await comment.inputValue(),"");
    await isolated();
    assert.deepEqual([server.posts(),threads().length],[posts,0]);

    // The one who wrote it is back. Only an editor can show that to this server.
    if(editor) await beCalled("dave"); else await replaced("erin","dave");
    if(editor) {
      [...server.rooms.get(id).sockets].find((s:any)=>s.who==="erin").ws.close(4003);
      await page.locator('output[data-state="revoked"]').waitFor();
    }
    await open.click();
    await saved(page);
    if(!editor) {
      assert.equal(await comment.inputValue(),"");
      await isolated();
      // Until a server says that nobody else has that name.
      server.older(false);
      server.namesakes();
      [...server.rooms.get(id).sockets].find((s:any)=>s.who==="dave").ws.close(4003);
      await open.click();
      await saved(page);
    }
    assert.equal(await comment.inputValue(),"canary draft");
    await asks();
    await page.waitForTimeout(2500);
    assert.deepEqual([server.posts(),threads().length],[posts,0]);
    await sendNow.click();
    await card.waitFor({state:"detached"});
    await t.waitFor(()=>assert.deepEqual(threads().map(({text,actor}:any)=>[text,actor]),[["canary comment",createHash("sha256").update(id+"dave").digest("hex").slice(0,12)]]));
    assert.equal(server.posts(),posts+1);
    await comment.fill("");
    // The room has it before this page hears of that.
    await saved(page);
    assert.equal(await warns(page),false);
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) for(const older of [true,false]) await t.test("drafts that a lost role put away come back only for the account that is known, on "+(older?"an older":"a current")+" server, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    server.namesakes("dave","erin");
    server.older(older);
    const page=await person("dave",lang,"nosos","#live/"+id), threads=()=>server.stored(id).threads();
    await same(server,id,[alice,page]);
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true}), open=button(page,ar?"فتح المستند من جديد":"Open the document again");
    const card=page.getByRole("region",{name:ar?"عمل لم يُرسل في علامة التبويب هذه":"Unsent work in this tab"}), save=card.getByRole("button",{name:ar?"حفظ نسخة مستقلة":"Save a separate copy"});
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const waits=(count:number)=>card.getByText(ar?"لم تُرسل: "+count+".":"were not sent: "+count+".").waitFor();
    const hidden=async()=>assert.doesNotMatch(await page.locator("dialog.live-panel").evaluate(el=>el.textContent+[...el.querySelectorAll("input,textarea")].map(field=>(field as HTMLInputElement).value).join()),/canary/);
    /** The server ends one connection, and the same page comes back with the next, as `to`. */
    const turn=async(from:string,to:string,code=4001)=>{
      await beCalled(to);
      [...server.rooms.get(id).sockets].find((s:any)=>s.who===from).ws.close(code);
    };
    const arrived=(who:string)=>t.waitFor(()=>assert.ok([...server.rooms.get(id).sockets].some((s:any)=>s.who===who)));
    const kept=async(count:number)=>{
      await waits(count);
      await hidden();
      await save.click();
      await card.locator('output[data-state="error"]').filter({hasText:older?ar?"لا يمكن التأكد من أن الحساب المسجّل دخوله الآن هو الذي كتب هذا":"It cannot be confirmed that the account that is signed in now wrote this":
        ar?"سجّل الدخول بالحساب الذي كتب هذا":"Sign in with the account that wrote this"}).waitFor();
      assert.equal(await warns(page),true);
    };

    let count=1;
    if(older) {
      // A comment that waited is refused. Nobody knows who is here by then, so it is not shown either.
      server.comments("refused");
      await fields(page).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });
      await comment.fill("canary comment");
      await button(page,ar?"تعليق":"Comment").click();
      await card.getByText(ar?"في انتظار الإرسال: 1.":"Waiting to be sent: 1.").waitFor();
      server.comments("");
      await page.route("**/v1/live/"+id+"/comments",route=>route.fulfill({status:409,json:{error:"changed"}}),{times:1});
      await card.getByRole("button",{name:ar?"إرسال الآن":"Send now"}).click();
      await waits(1);
      assert.equal(await comment.inputValue(),"");
      await hidden();
      count=2;
    }
    const posts=server.posts();
    await comment.fill("canary draft");
    server.grant(id,"dave","viewer");
    await turn("dave","dave");
    await comment.waitFor({state:"detached"});
    await waits(count);
    await hidden();

    // Somebody else of that name comes back with the connection, and may comment.
    await turn("dave","erin");
    if(!older) {
      await page.locator(".live-message").filter({hasText:ar?"سُجّل الدخول الآن بحساب آخر.":"Another account is signed in now."}).waitFor();
      await open.click();
    }
    await arrived("erin");
    await comment.waitFor();
    await saved(page);
    assert.equal(await comment.inputValue(),"");
    await kept(count);
    server.grant(id,"dave","commenter");
    if(older) {
      // The one who wrote it has the same name, which proves nothing. Nor does a role that changes.
      for(const role of ["commenter","viewer","commenter"]) {
        server.grant(id,"dave",role);
        await turn(role==="commenter" && [...server.rooms.get(id).sockets].some((s:any)=>s.who==="erin")?"erin":"dave","dave");
        await arrived("dave");
        await comment.waitFor({state:role==="viewer"?"detached":"visible"});
        await saved(page);
        if(role==="commenter") assert.equal(await comment.inputValue(),"");
        await kept(count);
      }
      // A server that knows the account, and that nobody else has the name.
      server.older(false);
      server.namesakes();
      await turn("dave","dave");
    } else {
      await turn("erin","dave",4003);
      await open.click();
    }
    await page.waitForFunction(name=>(document.querySelector('[placeholder="'+name+'"]') as HTMLInputElement|null)?.value==="canary draft",ar?"علّق على التحديد":"Comment on the selection");
    await saved(page);
    if(older) {
      await waits(1);
      await allowDownloads(page);
      const saving=page.waitForEvent("download"), parts=[];
      await save.click();
      for await(const part of await (await saving).createReadStream()) parts.push(part);
      assert.deepEqual(JSON.parse(Buffer.concat(parts).toString()).pending.map(({text}:any)=>text),["canary comment"]);
      await card.getByRole("button",{name:ar?"لديّ النسخة":"I have the copy"}).click();
    }
    await card.waitFor({state:"detached"});
    assert.deepEqual([server.posts(),threads().length],[posts,0]);
    // For the account that is known, a role that goes and comes takes nothing away.
    for(const role of ["viewer","commenter"]) {
      server.grant(id,"dave",role);
      await turn("dave","dave");
      await comment.waitFor({state:role==="viewer"?"detached":"visible"});
      await saved(page);
    }
    assert.equal(await comment.inputValue(),"canary draft");
    await comment.fill("");
    assert.equal(await warns(page),false);
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) for(const how of ["word","refusal"]) await t.test("a "+how+" that arrives when somebody else of the same name is here does nothing, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    server.namesakes("dave","erin");
    server.older(true);
    const page=await person("dave",lang,"nosos","#live/"+id), threads=()=>server.stored(id).threads();
    await same(server,id,[alice,page]);
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true}), card=page.getByRole("region",{name:ar?"عمل لم يُرسل في علامة التبويب هذه":"Unsent work in this tab"});
    const sendNow=card.getByRole("button",{name:ar?"إرسال الآن":"Send now"});
    const write=async(text:string)=>{
      await fields(page).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });
      await comment.fill(text);
      await button(page,ar?"تعليق":"Comment").click();
      await t.waitFor(async()=>assert.equal(await comment.inputValue(),""));
    };
    const asks=(count:number)=>card.getByText(ar?"في انتظار الإرسال: "+count+".":"Waiting to be sent: "+count+".").waitFor();
    const waits=(count:number)=>card.getByText(ar?"لم تُرسل: "+count+".":"were not sent: "+count+".").waitFor();
    const turn=async(from:string,to:string)=>{
      await page.context().addCookies([{name:"who",value:to,url:server.origin}]);
      [...server.rooms.get(id).sockets].find((s:any)=>s.who===from).ws.close(4001);
      await t.waitFor(()=>assert.ok([...server.rooms.get(id).sockets].some((s:any)=>s.who===to && !s.old)));
      for(const end of server.rooms.get(id).sockets) end.old=true;
      await saved(page);
    };
    /** The next answer to this is there, and the page gets it when the test says so. */
    const hold=(leaf:string,status=0)=>page.evaluate(({leaf,status})=>{
      const real=globalThis.fetch, state=globalThis as any;
      state.answer=null;
      globalThis.fetch=async(...request)=>{
        if(!String(request[0]).endsWith(leaf) || status && request[1]?.method!=="POST") return real(...request);
        globalThis.fetch=real;
        const answer=status?Response.json({error:"changed"},{status}):await real(...request);
        await new Promise<void>(go=>{ state.answer=go; });
        return answer;
      };
    },{leaf,status});
    const held=()=>page.waitForFunction(()=>(globalThis as any).answer);
    const answered=()=>page.evaluate(()=>{ (globalThis as any).answer(); return new Promise<void>(done=>setTimeout(done,300)); });
    const hidden=async()=>assert.doesNotMatch(await page.locator("dialog.live-panel").evaluate(el=>el.textContent+[...el.querySelectorAll("input,textarea")].map(field=>(field as HTMLInputElement).value).join()),/canary/);
    for(const end of server.rooms.get(id).sockets) end.old=true;

    if(how==="word") {
      // Dave wants his comment sent. Before the server has said who he is, Erin is here instead.
      server.comments("refused");
      await write("canary of dave");
      await asks(1);
      await hold("/room");
      await sendNow.click();
      await held();
      await turn("dave","erin");
      await waits(1);
      await write("of erin");
      await asks(2);
      server.comments("");
      const posts=server.posts();
      await answered();
      await card.locator('output[data-state="error"]').filter({hasText:ar?"تغيّر المستند في هذه الأثناء.":"The document changed meanwhile."}).waitFor();
      assert.deepEqual([server.posts(),threads().length],[posts,0]);
      // She can send what she wrote herself, and no more than that.
      await sendNow.click();
      await t.waitFor(()=>assert.equal(threads().length,1));
      await waits(1);
      assert.equal(await sendNow.count(),0);
      assert.deepEqual([threads()[0].text,server.posts()],["of erin",posts+1]);
    } else {
      // The comment of Dave is on its way when he loses his role. It is refused when Erin is here.
      await hold("/comments",409);
      await write("canary of dave");
      await held();
      server.grant(id,"dave","viewer");
      await turn("dave","dave");
      await waits(1);
      await turn("dave","erin");
      await comment.waitFor();
      await answered();
      assert.equal(await comment.inputValue(),"");
      assert.equal(await page.locator(".live-message").filter({hasText:ar?"تغيّر النص في هذه الأثناء.":"The text changed meanwhile."}).count(),0);
      await waits(1);
      assert.equal(threads().length,0);
    }
    await hidden();
    await card.getByRole("button",{name:ar?"حفظ نسخة مستقلة":"Save a separate copy"}).click();
    await card.locator('output[data-state="error"]').filter({hasText:ar?"لا يمكن التأكد من أن الحساب المسجّل دخوله الآن هو الذي كتب هذا":"It cannot be confirmed that the account that is signed in now wrote this"}).waitFor();
    assert.equal(await warns(page),true);
    await well(alice,page);
  });

  await t.test("a comment from a journal without marks is not sent again by itself after a reload",{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    server.grant(id,"dave","editor");
    server.older(true);
    const page=await person("dave");
    await page.locator("#liveShare").click();
    await button(page,"Start an empty one").waitFor();
    const target=server.stored(id).list().find(({text}:any)=>text)!.id;
    await page.evaluate(async({id,target})=>{
      const path=performance.getEntriesByType("resource").find(e=>e.name.includes("/live-journal."))!.name;
      const {provision}=await import(path), info=await (await fetch("/v1/live/"+id+"/room")).json(), store=await provision(id,info);
      await store.add({actor:info.actor,note:{id:crypto.randomUUID(),kind:"comment",text:"from before",anchor:{target,start:0,end:1,rev:0}}});
      store.close();
    },{id,target});
    const card=page.getByRole("region",{name:"Unsent work in this tab"}), asks=()=>card.getByText("Waiting to be sent: 1.").waitFor();
    const visit=async()=>{ await anew(page,server.origin+"/en/nosos#live/"+id); await saved(page); await asks(); };
    await visit();
    server.comments("refused");
    const posts=server.posts();
    await card.getByRole("button",{name:"Send now"}).click();
    await t.waitFor(()=>assert.equal(server.posts(),posts+1));
    await asks();
    server.comments("");
    server.older(false);
    await visit();
    await page.waitForTimeout(2500);
    assert.deepEqual([server.posts(),server.stored(id).threads().length,(await kept(page)).length],[posts+1,0,1]);
    await card.getByRole("button",{name:"Send now"}).click();
    await card.waitFor({state:"detached"});
    // The card goes when it is on its way, which is before the room has it.
    await t.waitFor(()=>assert.deepEqual(server.stored(id).threads().map(({text}:any)=>text),["from before"]));
    await t.waitFor(async()=>assert.deepEqual(await kept(page),[]));
    assert.equal(server.posts(),posts+2);
    await well(alice,page);
  });

  await t.test("edits that were kept under a name of two accounts go to neither, and older pages cannot take them",{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"editor");
    server.namesakes("dave","erin");
    const page=await person("dave");
    await page.locator("#liveShare").click();
    await button(page,"Start an empty one").waitFor();
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    /** In the page: what this account gets, or `before` gets, and what is left under the old seed. */
    const ask=(step:"plant"|"now"|"before",text="")=>page.evaluate(async({id,step,text})=>{
      const path=performance.getEntriesByType("resource").find(e=>e.name.includes("/live-journal."))!.name, field="maktab-live-"+id;
      const {journal,provision}=await import(path), info=await (await fetch("/v1/live/"+id+"/room")).json();
      const item=(text:string)=>({actor:info.actor,note:{id:crypto.randomUUID(),kind:"comment",text}});
      const words=(rows:any[])=>rows.map(({value})=>value.note.text).sort();
      const seed=()=>{ const raw=sessionStorage.getItem(field); return raw?journal(id,new Uint8Array(JSON.parse(raw))):null; };
      let got:any;
      if(step==="plant") {
        sessionStorage.setItem(field,JSON.stringify([...crypto.getRandomValues(new Uint8Array(32))]));
        await (await seed()).add(item(text));
      } else if(step==="now") {
        const store=await provision(id,info);
        if(text) await store.add(item(text));
        got=words(await store.list());
        store.close();
      } else {
        // What a page from before #326 does until it takes the rows over: it names nobody, and goes
        // by `actor` alone. Any refusal but these three makes it try again, and it deletes nothing.
        const response=await fetch("/v1/live/"+id+"/recovery/key",{method:"POST"});
        if(!response.ok) got=[401,403,404].includes(response.status)?"deleted":"waits";
        else {
          const {actor}=await response.json();
          got=words((await (await seed()).list()).filter(({value}:any)=>value.actor===actor));
        }
      }
      const old=await seed(), left=old?words(await old.list()):null;
      old?.close();
      return {got,left};
    },{id,step,text});

    // A server that says nothing about it leaves the v3 row alone. A v4 row has a key of its account.
    server.older(true);
    await ask("plant","v3");
    assert.deepEqual(await ask("now","v4 of dave"),{got:["v4 of dave"],left:["v3"]});
    server.older(false);
    for(const [who,got] of [["erin",[]],["dave",["v4 of dave"]]] as const) {
      await beCalled(who);
      assert.deepEqual(await ask("before"),{got:"waits",left:["v3"]});
      assert.deepEqual(await ask("now"),{got,left:["v3"]});
    }
    // Once the name is of one account, both kinds are back, each of them once.
    server.namesakes();
    assert.deepEqual(await ask("before"),{got:["v3"],left:["v3"]});
    for(let i=0;i<2;i++) assert.deepEqual(await ask("now"),{got:["v3","v4 of dave"],left:null});
    await well(alice,page);
  });

  for(const checked of [false,true]) await t.test("a suggestion that is "+(checked?"part":"no part")+" of a comment stays that way when the document is opened again",{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    server.grant(id,"dave","commenter");
    const dave=await person("dave","en","nosos","#live/"+id);
    await same(server,id,[alice,dave]);
    const comment=dave.getByPlaceholder("Comment on the selection"), box=dave.getByLabel("Suggest other words"), words=dave.getByLabel("Suggested text");
    const select=()=>fields(dave).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });
    await select();
    await box.check();
    await words.fill("other words");
    if(!checked) await box.uncheck();
    await comment.fill("a reason");
    server.signOut("dave");
    [...server.rooms.get(id).sockets].find((s:any)=>s.who==="dave").ws.close(4003);
    await dave.locator(".live-message").filter({hasText:"You are signed out."}).waitFor();
    server.signIn("dave");
    await button(dave,"Open the document again").click();
    await saved(dave);
    assert.equal(await comment.inputValue(),"a reason");
    assert.equal(await box.isChecked(),checked);
    assert.equal(await words.isVisible(),checked);
    if(!checked) await select();
    await button(dave,"Comment").click();
    await alice.locator("article").getByText("a reason").waitFor();
    assert.equal(server.stored(id).threads()[0].suggestion,checked?"other words":undefined);
    await t.waitFor(async()=>assert.equal(await comment.inputValue(),""));
    if(!checked) {
      // The words are still there. Signing out shows them, and does not make them part of anything.
      assert.equal(await warns(dave),true);
      await button(dave,"Sign out").click();
      await dave.locator(".live-message").filter({hasText:"Send or clear the comment"}).waitFor();
      assert.equal(await words.inputValue(),"other words");
      assert.ok(await words.isVisible());
      assert.equal(await box.isChecked(),false);
      await button(dave,"Discard this text").click();
      await words.waitFor({state:"hidden"});
    }
    assert.equal(await warns(dave),false);
    await well(alice,dave);
  });

  for(const lang of ["en","ar"]) await t.test("a copy that was begun is not for the account that comes next, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    const page=await person("dave",lang,"nosos","#live/"+id), open=button(page,ar?"فتح المستند من جديد":"Open the document again");
    await same(server,id,[alice,page]);
    await allowDownloads(page);
    let files=0;
    page.on("download",()=>{ files++; });
    const card=page.getByRole("region",{name:ar?"عمل لم يُرسل في علامة التبويب هذه":"Unsent work in this tab"}), save=card.getByRole("button",{name:ar?"حفظ نسخة مستقلة":"Save a separate copy"});
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const failed=(en:string,arabic:string)=>card.locator('output[data-state="error"]').filter({hasText:ar?arabic:en}).waitFor();
    const changed=()=>failed("The document changed meanwhile.","تغيّر المستند في هذه الأثناء."), owner=()=>failed("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    const waits=()=>card.getByText(ar?"لم تُرسل: 1.":"were not sent: 1.").waitFor();
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true});

    // The session of Dave ends with a comment that was not sent.
    server.offline("dave");
    await page.locator('output[data-state="offline"]').waitFor();
    await fields(page).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });
    await comment.fill("canary of dave");
    await button(page,ar?"تعليق":"Comment").click();
    await t.waitFor(async()=>assert.equal(await comment.inputValue(),""));
    server.signOut("dave");
    server.online("dave");
    await page.evaluate(()=>window.dispatchEvent(new Event("online")));
    await waits();
    server.signIn("dave");

    // The server says that it is Dave, and by the time the page hears it Erin is signed in.
    await holdAnswer(page,"/room");
    await save.click();
    await answerHeld(page);
    await beCalled("erin");
    await giveAnswer(page);
    await owner();

    // The same, and she has opened the document as well.
    await beCalled("dave");
    await holdAnswer(page,"/room");
    await save.click();
    await answerHeld(page);
    await beCalled("erin");
    await open.click();
    await saved(page);
    await giveAnswer(page);
    await changed();
    await concealed(page);

    // While the window for the file is open, in an older and in the same session of the panel.
    await page.evaluate(()=>{
      const state=globalThis as any;
      state.written=0;
      state.showSaveFilePicker=()=>new Promise(done=>{ state.choose=()=>done({createWritable:async()=>{
        await state.writable?.();
        return {write:async()=>{ state.written++; },close:async()=>{ state.written++; },abort:async()=>{}};
      }}); });
    });
    const choose=async()=>{ await page.waitForFunction(()=>(globalThis as any).choose); await page.evaluate(()=>{ const state=globalThis as any, {choose}=state; state.choose=null; choose(); }); };
    await beCalled("dave");
    await save.click();
    await page.waitForFunction(()=>(globalThis as any).choose);
    await beCalled("erin");
    await choose();
    await owner();
    await beCalled("dave");
    await save.click();
    await page.waitForFunction(()=>(globalThis as any).choose);
    await beCalled("erin");
    [...server.rooms.get(id).sockets].find((s:any)=>s.who==="erin").ws.close(4003);
    await open.click();
    await saved(page);
    await choose();
    await changed();
    assert.deepEqual([files,await page.evaluate(()=>(globalThis as any).written)],[0,0]);

    // Nobody else decides that it is not needed either, and no answer is not a yes.
    const discard=async()=>{
      await card.getByRole("button",{name:ar?"تجاهل":"Discard",exact:true}).click();
      await page.getByRole("dialog",{name:ar?"هل تريد تجاهل هذه التعديلات؟":"Discard these edits?"}).getByRole("button",{name:ar?"تجاهل":"Discard",exact:true}).click();
    };
    await discard();
    await owner();
    await beCalled("dave");
    await page.route("**/v1/live/"+id+"/room",route=>route.fulfill({status:503,json:{}}),{times:1});
    await discard();
    await failed("Could not check who is signed in","تعذّر التحقق من الحساب المسجّل دخوله");
    await waits();
    await concealed(page);

    // Its writer still gets it, once the file is offered and they say that it is there.
    await allowDownloads(page);
    const [copy]=await Promise.all([page.waitForEvent("download"),save.click()]);
    assert.deepEqual(JSON.parse(readFileSync(await copy.path(),"utf8")).pending.map(({text}:any)=>text),["canary of dave"]);
    await card.getByRole("button",{name:ar?"لديّ النسخة":"I have the copy"}).click();
    await card.waitFor({state:"detached"});
    assert.equal(server.stored(id).threads().length,0);
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("signing out shows unsent work only to its writer, and lets others leave it, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    const page=await person("dave",lang,"nosos","#live/"+id), out=button(page,ar?"تسجيل الخروج":"Sign out"), aside=button(page,ar?"حفظ نسخة منها أو تجاهلها":"Save a copy or discard them");
    await same(server,id,[alice,page]);
    await allowDownloads(page);
    const sealed=page.getByRole("region",{name:ar?"عُثر على تعديلات لم تُرسل":"Unsent edits found"}), card=page.getByRole("region",{name:ar?"عمل لم يُرسل في علامة التبويب هذه":"Unsent work in this tab"});
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true}), leave=button(page,ar?"اتركها دون إرسال وسجّل الخروج":"Leave them unsent and sign out");
    const error=(en:string,arabic:string)=>sealed.locator('output[data-state="error"]').filter({hasText:ar?arabic:en}).waitFor();

    await noRetry(page);
    server.offline("dave");
    await page.locator('output[data-state="offline"]').waitFor();
    await fields(page).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });
    await comment.fill("canary of dave");
    await button(page,ar?"تعليق":"Comment").click();
    await t.waitFor(async()=>assert.equal(await comment.inputValue(),""));

    // Without a connection nobody can tell who is here, so it stays queued.
    await out.click();
    await said("The document is not fully saved yet.","لم يكتمل حفظ المستند بعد.");
    await aside.click();
    await said("Could not check who is signed in","تعذّر التحقق من الحساب المسجّل دخوله");
    assert.deepEqual([await sealed.count(),await leave.count()],[0,0]);
    await concealed(page);
    assert.equal(await warns(page),true);

    // Erin is signed in by now, and the document has not noticed.
    await beCalled("erin");
    await aside.click();
    await said("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    await leave.waitFor();
    assert.equal(await sealed.count(),0);
    await concealed(page);

    // Dave is back and sets it aside. Then it is Erin again: she gets none of it, and can go.
    server.online("dave");
    await beCalled("dave");
    await aside.click();
    await sealed.getByText("canary of dave").waitFor();
    await beCalled("erin");
    const save=sealed.getByRole("button",{name:ar?"حفظ نسخة مستقلة":"Save a separate copy"});
    let files=0;
    const count=()=>{ files++; };
    page.on("download",count);
    await save.click();
    await error("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    await concealed(page);
    await sealed.getByText(ar?"تغييرات لم تُرسل: 1":"Unsent changes: 1").waitFor();
    assert.equal(await save.count(),0);
    await sealed.getByRole("button",{name:ar?"تجاهل":"Discard",exact:true}).click();
    await page.getByRole("dialog",{name:ar?"هل تريد تجاهل هذه التعديلات؟":"Discard these edits?"}).getByRole("button",{name:ar?"تجاهل":"Discard",exact:true}).click();
    await t.waitFor(async()=>assert.equal(await sealed.count(),1));
    await out.click();
    await leave.click();
    await said("You are signed out of Maktab in this browser.","سُجّل خروجك من مكتب في هذا المتصفح.");
    await card.getByText(ar?"لم تُرسل: 1.":"were not sent: 1.").waitFor();
    await concealed(page);
    assert.deepEqual([files,await sealed.count(),server.stored(id).threads().length,await warns(page)],[0,0,0,true]);

    // It was lost for nobody.
    await beCalled("dave");
    const [copy]=await Promise.all([page.waitForEvent("download"),card.getByRole("button",{name:ar?"حفظ نسخة مستقلة":"Save a separate copy"}).click()]);
    assert.deepEqual(JSON.parse(readFileSync(await copy.path(),"utf8")).pending.map(({text}:any)=>text),["canary of dave"]);
    await card.getByRole("button",{name:ar?"لديّ النسخة":"I have the copy"}).click();
    await card.waitFor({state:"detached"});
    assert.equal(await warns(page),false);
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("the words of a recovery copy are there only while its writer is, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["bob","erin"]) server.grant(id,name,"editor");
    const page=await person("bob",lang,"nosos","#live/"+id), url=page.url(), canary="canary of bob";
    await same(server,id,[alice,page]);
    const card=page.getByRole("region",{name:ar?"عُثر على تعديلات لم تُرسل":"Unsent edits found"}), words=card.getByText(canary);
    const open=card.getByRole("button",{name:ar?"فتح نسخة الاسترداد":"Open recovery copy"}), save=card.getByRole("button",{name:ar?"حفظ نسخة مستقلة":"Save a separate copy"});
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const focus=()=>page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    const shut=()=>page.keyboard.press("Escape"), reopen=()=>page.locator("#liveShare").click();
    const error=(en:string,arabic:string)=>card.locator('output[data-state="error"]').filter({hasText:ar?arabic:en}).waitFor();
    const owner=()=>error("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    const covered=async()=>{
      await card.getByText(ar?/^تغييرات لم تُرسل: \d+$/:/^Unsent changes: \d+$/).waitFor();
      await concealed(page);
      assert.deepEqual([await fields(page).count(),await save.count(),await warns(page)],[0,0,true]);
    };

    await page.evaluate(()=>{ WebSocket.prototype.send=()=>{}; });
    await fields(page).first().fill(canary);
    await page.locator('output[data-state="local"]').waitFor();
    [...server.rooms.get(id).sockets].find((s:any)=>s.who==="bob").ws.close(4002);
    await words.waitFor();
    assert.equal((await texts(page))[0],canary);

    // Closed by Bob and opened by Erin, and then by him again.
    await shut();
    await page.waitForFunction(()=>!document.querySelector<HTMLDialogElement>("dialog.live-panel")!.open);
    await t.waitFor(()=>concealed(page));
    await beCalled("erin");
    await reopen();
    await owner();
    await covered();
    await open.click();
    await owner();
    await covered();
    await beCalled("bob");
    await shut();
    await reopen();
    await words.waitFor();
    assert.equal(await card.locator('output[data-state="error"]').count(),0);
    await open.click();
    await save.waitFor();
    assert.equal((await texts(page))[0],canary);

    // Nobody can tell who is here, and later somebody can.
    await page.route("**/v1/live/"+id+"/room",route=>route.fulfill({status:503,json:{}}),{times:1});
    await focus();
    await error("Could not check who is signed in","تعذّر التحقق من الحساب المسجّل دخوله");
    await covered();
    await focus();
    await words.waitFor();
    await open.click();
    await save.waitFor();

    // Erin signs in elsewhere, and an answer about Bob is still on its way.
    await holdAnswer(page,"/room");
    await focus();
    await answerHeld(page);
    await beCalled("erin");
    await focus();
    await owner();
    await covered();
    await giveAnswer(page);
    await page.waitForTimeout(300);
    await covered();

    // She can go. The copy is on the device for him, and nobody else.
    await button(page,ar?"تسجيل الخروج":"Sign out").click();
    await button(page,ar?"اتركها دون إرسال وسجّل الخروج":"Leave them unsent and sign out").click();
    await page.locator(".live-message").filter({hasText:ar?"سُجّل خروجك من مكتب في هذا المتصفح.":"You are signed out of Maktab in this browser."}).waitFor();
    await concealed(page);
    assert.equal(await card.count(),0);
    const back=async(name:string)=>{ server.signIn(name); await beCalled(name); await anew(page,url); };
    await back("erin");
    await saved(page);
    await concealed(page);
    await back("bob");
    await words.waitFor();
    await open.click();
    await save.waitFor();
    assert.equal((await texts(page))[0],canary);
    await card.getByRole("button",{name:ar?"تجاهل":"Discard",exact:true}).click();
    await page.getByRole("dialog",{name:ar?"هل تريد تجاهل هذه التعديلات؟":"Discard these edits?"}).getByRole("button",{name:ar?"تجاهل":"Discard",exact:true}).click();
    await card.waitFor({state:"detached"});
    await saved(page);
    assert.equal(server.rooms.get(id).store.row.rev,0);
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) for(const what of ["withheld","refused","draft"]) await t.test("another account signs out past work that is not its own ("+what+") before the connection knows, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    server.older(what==="withheld");
    const page=await person("dave",lang,"nosos","#live/"+id), out=button(page,ar?"تسجيل الخروج":"Sign out");
    await same(server,id,[alice,page]);
    await allowDownloads(page);
    let files=0;
    page.on("download",()=>{ files++; });
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true}), leave=button(page,ar?"اتركها دون إرسال وسجّل الخروج":"Leave them unsent and sign out");
    const card=page.getByRole("region",{name:ar?"عمل لم يُرسل في علامة التبويب هذه":"Unsent work in this tab"}), sendNow=card.getByRole("button",{name:ar?"إرسال الآن":"Send now"}), save=card.getByRole("button",{name:ar?"حفظ نسخة مستقلة":"Save a separate copy"});
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const waits=(count:number)=>card.getByText(ar?"لم تُرسل: "+count+".":"were not sent: "+count+".").waitFor();
    const write=async(text:string)=>{
      await fields(page).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });
      await comment.fill(text);
      await button(page,ar?"تعليق":"Comment").click();
      await t.waitFor(async()=>assert.equal(await comment.inputValue(),""));
    };
    const texts:string[]=[];

    if(what==="withheld") {
      // It failed on an older server, and waits for a word now that the server can tell who it is.
      server.comments("refused");
      await write("canary withheld");
      await sendNow.waitFor();
      server.comments("");
      server.older(false);
      const before=[...server.rooms.get(id).sockets].find((s:any)=>s.who==="dave");
      before.ws.close(1001);
      await t.waitFor(()=>assert.ok([...server.rooms.get(id).sockets].some((s:any)=>s.who==="dave" && s!==before)));
      await saved(page);
      await sendNow.waitFor();
      texts.push("canary withheld");
    } else if(what==="refused") {
      // It comes back while the next one is being written, so it finds no free field.
      const gate=Promise.withResolvers<void>();
      await page.route("**/v1/live/"+id+"/comments",async route=>{ await gate.promise; await route.fulfill({status:409,json:{error:"changed"}}); },{times:1});
      await write("canary refused");
      await comment.fill("canary draft");
      gate.resolve();
      await waits(1);
      await saved(page);
      texts.push("canary refused","canary draft");
    } else {
      await comment.fill("canary draft");
      texts.push("canary draft");
    }
    const posts=server.posts(), live=()=>[...server.rooms.get(id).sockets].filter((s:any)=>s.who==="dave").length;

    // Dave himself has to decide, also if nobody can tell for a moment that it is him.
    for(const fails of [false,true]) {
      if(fails) await page.route("**/v1/live/"+id+"/room",route=>route.fulfill({status:503,json:{}}),{times:1});
      await out.click();
      if(what==="draft") await (fails?said("Could not check who is signed in","تعذّر التحقق من الحساب المسجّل دخوله"):said("Send or clear the comment you are writing","أرسل التعليق الذي تكتبه أو امسحه"));
      else await said("Save or discard your unsent edits first","احفظ تعديلاتك التي لم تُرسل");
      assert.equal(await leave.count(),0);
    }
    assert.equal(live(),1);

    await beCalled("erin");
    if(what!=="draft") {
      const owner=()=>card.locator('output[data-state="error"]').filter({hasText:ar?"سجّل الدخول بالحساب الذي كتب هذا":"Sign in with the account that wrote this"}).waitFor();
      if(what==="withheld") { await sendNow.click(); await owner(); }
      await save.click();
      await owner();
      await card.getByRole("button",{name:ar?"تجاهل":"Discard",exact:true}).click();
      await page.getByRole("dialog",{name:ar?"هل تريد تجاهل هذه التعديلات؟":"Discard these edits?"}).getByRole("button",{name:ar?"تجاهل":"Discard",exact:true}).click();
      await owner();
      assert.equal(await card.count(),1);
    }
    assert.equal(live(),1);
    await out.click();
    await said("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    await leave.waitFor();
    assert.equal(await button(page,ar?"تجاهل هذا النص":"Discard this text").count(),0);
    await leave.click();
    await said("You are signed out of Maktab in this browser.","سُجّل خروجك من مكتب في هذا المتصفح.");
    await waits(texts.length);
    await concealed(page);
    assert.deepEqual([files,server.posts(),server.stored(id).threads().length,await warns(page)],[0,posts,0,true]);

    // All of it is still there for the one who wrote it.
    await beCalled("dave");
    const [copy]=await Promise.all([page.waitForEvent("download"),save.click()]);
    assert.deepEqual(JSON.parse(readFileSync(await copy.path(),"utf8")).pending.map(({text}:any)=>text),texts);
    await card.getByRole("button",{name:ar?"لديّ النسخة":"I have the copy"}).click();
    await card.waitFor({state:"detached"});
    assert.equal(await warns(page),false);
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("a check that fails on one card covers the words of the other, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    const page=await person("dave",lang,"nosos","#live/"+id);
    await same(server,id,[alice,page]);
    await allowDownloads(page);
    let files=0;
    page.on("download",()=>{ files++; });
    const copies=page.getByRole("region",{name:ar?"عُثر على تعديلات لم تُرسل":"Unsent edits found"}), card=page.getByRole("region",{name:ar?"عمل لم يُرسل في علامة التبويب هذه":"Unsent work in this tab"});
    const named=(region:typeof card,en:string,arabic:string)=>region.getByRole("button",{name:ar?arabic:en,exact:true});
    const open=named(copies,"Open recovery copy","فتح نسخة الاسترداد"), save=named(copies,"Save a separate copy","حفظ نسخة مستقلة"), words=copies.getByText("canary copy");
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true});
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const focus=()=>page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    const write=async(text:string)=>{
      await fields(page).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });
      await comment.fill(text);
      await button(page,ar?"تعليق":"Comment").click();
      await t.waitFor(async()=>assert.equal(await comment.inputValue(),""));
    };

    // One comment was refused while the field was in use. Another is on its way when the room ends the connection.
    const gate=Promise.withResolvers<void>();
    await page.route("**/v1/live/"+id+"/comments",async route=>{ await gate.promise; await route.fulfill({status:409,json:{error:"changed"}}); },{times:1});
    await write("canary refused");
    await comment.fill("in the way");
    gate.resolve();
    await card.getByText(ar?"لم تُرسل: 1.":"were not sent: 1.").waitFor();
    await comment.fill("");
    await saved(page);
    // The request stays here until it is answered. A route that is taken away would let it go on to the room.
    const sent=Promise.withResolvers<Route>(), hold=(route:Route)=>route.request().method()==="POST"?sent.resolve(route):route.fallback();
    await page.route("**/v1/live/"+id+"/comments",hold);
    await write("canary copy");
    const held=await sent.promise;
    [...server.rooms.get(id).sockets].find((s:any)=>s.who==="dave").ws.close(4002);
    await words.waitFor();
    await card.waitFor();
    await held.fulfill({status:503,json:{}});
    await page.unroute("**/v1/live/"+id+"/comments",hold);

    const shown=async()=>{
      // The words may be there already. So they are taken away here, and only the page puts them back, once it
      // has used the answer to this very question: one to an earlier question makes it ask again.
      await copies.locator(".recovery-diff > span").last().evaluate(preview=>{
        preview.textContent="not proven yet";
        window.dispatchEvent(new Event("focus"));
      });
      await words.waitFor();
      if(await open.count()) await open.click();
      await save.waitFor();
      await fields(page).first().waitFor();
    };
    const covered=async()=>{
      await copies.getByText(ar?"تغييرات لم تُرسل: 1":"Unsent changes: 1",{exact:true}).waitFor();
      await concealed(page);
      assert.deepEqual([await fields(page).count(),await save.count(),await named(copies,"I have the copy","لديّ النسخة").count(),await card.count(),await warns(page)],[0,0,0,1,true]);
    };
    const error=(en:string,arabic:string)=>card.locator('output[data-state="error"]').filter({hasText:ar?arabic:en}).waitFor();
    const owner=()=>error("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    const discard=async(region:typeof card)=>{
      await named(region,"Discard","تجاهل").click();
      await page.getByRole("dialog",{name:ar?"هل تريد تجاهل هذه التعديلات؟":"Discard these edits?"}).getByRole("button",{name:ar?"تجاهل":"Discard",exact:true}).click();
    };
    const keep=named(card,"Save a separate copy","حفظ نسخة مستقلة");

    // That wait ends when the page has the answer, and not when the answer is there and everything is still on the screen.
    await shown();
    assert.deepEqual([await words.isVisible(),await save.isVisible()],[true,true]);
    await holdAnswer(page,"/room");
    let proven=false;
    const proof=shown().then(()=>{ proven=true; });
    proof.catch(()=>{});
    await answerHeld(page);
    await save.waitFor();
    assert.deepEqual([proven,await words.count()],[false,0]);
    await giveAnswer(page);
    await proof;
    assert.ok(await words.isVisible());

    // Nothing but the card for the refused comment asks who is here.
    for(const act of [()=>keep.click(),()=>discard(card)]) for(const unsure of [false,true]) {
      await shown();
      if(unsure) await page.route("**/v1/live/"+id+"/room",route=>route.fulfill({status:503,json:{}}),{times:1});
      else await beCalled("erin");
      await act();
      if(unsure) await error("Could not check who is signed in","تعذّر التحقق من الحساب المسجّل دخوله");
      else await owner();
      await covered();
      await beCalled("dave");
    }
    assert.equal(files,0);

    // An answer about Dave that comes after that brings nothing back, whichever card asked.
    await shown();
    await holdAnswer(page,"/room");
    await focus();
    await answerHeld(page);
    await beCalled("erin");
    await keep.click();
    await owner();
    await covered();
    await giveAnswer(page);
    await page.waitForTimeout(300);
    await covered();
    await beCalled("dave");
    await shown();
    await holdAnswer(page,"/room");
    await keep.click();
    await answerHeld(page);
    await beCalled("erin");
    await focus();
    await covered();
    await giveAnswer(page);
    await error("The document changed meanwhile.","تغيّر المستند في هذه الأثناء.");
    await covered();
    assert.equal(files,0);

    // A button that is there since Dave saved the file is not for Erin. He goes on where he was.
    await beCalled("dave");
    await shown();
    const [copy]=await Promise.all([page.waitForEvent("download"),keep.click()]);
    assert.deepEqual(JSON.parse(readFileSync(await copy.path(),"utf8")).pending.map(({text}:any)=>text),["canary refused"]);
    const have=named(card,"I have the copy","لديّ النسخة");
    await have.waitFor();
    await beCalled("erin");
    await have.click();
    await owner();
    await covered();
    await beCalled("dave");
    await shown();
    await have.click();
    await card.waitFor({state:"detached"});
    assert.ok(await words.isVisible());
    await discard(copies);
    await copies.waitFor({state:"detached"});
    await saved(page);
    assert.equal(files,1);
    assert.equal(server.stored(id).threads().length,0);
    assert.equal(await warns(page),false);
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) for(const hidden of [false,true]) await t.test("a button that discards "+(hidden?"a hidden suggestion":"a draft")+" is for what it was shown with, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    const page=await person("dave",lang,"nosos","#live/"+id), out=button(page,ar?"تسجيل الخروج":"Sign out");
    await same(server,id,[alice,page]);
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true}), box=page.getByLabel(ar?"اقتراح كلمات أخرى":"Suggest other words"), suggestion=page.getByLabel(ar?"النص المقترح":"Suggested text");
    const field=hidden?suggestion:comment, discard=button(page,ar?"تجاهل هذا النص":"Discard this text"), leave=button(page,ar?"اتركها دون إرسال وسجّل الخروج":"Leave them unsent and sign out");
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const owner=()=>said("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا"), changed=()=>said("The document changed meanwhile.","تغيّر المستند في هذه الأثناء.");
    const identity=()=>said("Could not check who is signed in","تعذّر التحقق من الحساب المسجّل دخوله");
    const unsure=()=>page.route("**/v1/live/"+id+"/room",route=>route.fulfill({status:503,json:{}}),{times:1});
    const asked=async()=>{
      await out.click();
      await said("Send or clear the comment you are writing","أرسل التعليق الذي تكتبه أو امسحه");
      await discard.waitFor();
      assert.ok(await field.isVisible());
    };
    /** The words are all there, and the button is not. */
    const stays=async(text:string,may:boolean)=>{
      assert.equal(await field.inputValue(),text);
      assert.deepEqual([await discard.count(),await leave.count(),await warns(page)],[0,may?1:0,true]);
    };
    if(hidden) {
      await fields(page).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });
      await box.check();
      await suggestion.fill("one");
      await box.uncheck();
      assert.equal(await suggestion.isVisible(),false);
    } else await comment.fill("one");

    // Nobody can tell who is here: nothing is shown and nothing is offered.
    await unsure();
    await out.click();
    await identity();
    await stays("one",false);
    if(hidden) assert.equal(await suggestion.isVisible(),false);

    // It was shown to Dave, and somebody else presses it, or nobody can tell who.
    for(const foreign of [true,false]) {
      await asked();
      if(foreign) await beCalled("erin"); else await unsure();
      await discard.click();
      await (foreign?owner():identity());
      await stays("one",foreign);
      if(hidden) assert.equal(await suggestion.isVisible(),false);
      await beCalled("dave");
    }

    // It was about other words, before the click or while the server is asked.
    await asked();
    await field.fill("two");
    await discard.click();
    await changed();
    await stays("two",false);
    await asked();
    await holdAnswer(page,"/room");
    await discard.click();
    await answerHeld(page);
    await field.fill("three");
    await giveAnswer(page);
    await changed();
    await stays("three",false);

    // Another connection has begun meanwhile.
    await asked();
    await holdAnswer(page,"/room");
    await discard.click();
    await answerHeld(page);
    const before=[...server.rooms.get(id).sockets].find((s:any)=>s.who==="dave");
    before.ws.close(1001);
    await t.waitFor(()=>assert.ok([...server.rooms.get(id).sockets].some((s:any)=>s.who==="dave" && s!==before)));
    await saved(page);
    await giveAnswer(page);
    await changed();
    await stays("three",false);

    // Dave himself, with the words that he sees.
    await asked();
    await discard.click();
    await t.waitFor(async()=>assert.equal(await field.inputValue(),""));
    assert.equal(await warns(page),false);
    await out.click();
    await said("You are signed out of Maktab in this browser.","سُجّل خروجك من مكتب في هذا المتصفح.");
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("a question about a draft ends with what it was about, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    const page=await person("dave",lang,"nosos","#live/"+id), out=button(page,ar?"تسجيل الخروج":"Sign out");
    await same(server,id,[alice,page]);
    const box=page.getByLabel(ar?"اقتراح كلمات أخرى":"Suggest other words"), suggestion=page.getByLabel(ar?"النص المقترح":"Suggested text");
    const discard=button(page,ar?"تجاهل هذا النص":"Discard this text"), leave=button(page,ar?"اتركها دون إرسال وسجّل الخروج":"Leave them unsent and sign out");
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const changed=()=>said("The document changed meanwhile.","تغيّر المستند في هذه الأثناء.");
    const focus=()=>page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    const select=(to:number)=>fields(page).nth(1).evaluate((area:HTMLTextAreaElement,to)=>{ area.focus(); area.setSelectionRange(0,to); area.dispatchEvent(new Event("select")); },to);
    const awayAndBack=async()=>{ await select(2); await select(4); };
    const shut=()=>page.evaluate(()=>{ document.querySelector(".live-content")!.closest("dialog")!.close(); });
    const reopen=()=>page.locator("#liveShare").click();
    const asked=async()=>{
      await out.click();
      await discard.waitFor();
      assert.ok(await suggestion.isVisible());
    };
    /** The text is there, for nobody to see, and nothing offers to delete it. */
    const gone=async(quiet=false)=>{
      await suggestion.waitFor({state:"hidden"});
      assert.deepEqual([await discard.count(),await suggestion.inputValue(),await warns(page)],[0,"one",true]);
      if(quiet) assert.equal(await page.locator(".live-message").textContent(),"");
    };
    await select(4);
    await box.check();
    await suggestion.fill("one");
    await box.uncheck();

    // Other words are selected while it is shown. Selecting the first ones again asks nothing.
    await asked();
    await select(2);
    await gone(true);
    await select(4);
    await gone(true);
    // While the server is asked before it is shown, and before it is deleted.
    await holdAnswer(page,"/room");
    await out.click();
    await answerHeld(page);
    await awayAndBack();
    await giveAnswer(page);
    await changed();
    await gone();
    await asked();
    await holdAnswer(page,"/room");
    await discard.click();
    await answerHeld(page);
    await awayAndBack();
    await gone();
    await giveAnswer(page);
    await changed();
    await gone();

    // The same words, written anew.
    await asked();
    await holdAnswer(page,"/room");
    await discard.click();
    await answerHeld(page);
    await suggestion.fill("two");
    await suggestion.fill("one");
    await giveAnswer(page);
    await changed();
    await gone();

    // It is not in sight any more.
    await asked();
    await tab(page,ar?"الأشخاص":"People").click();
    await gone(true);
    await tab(page,ar?"الغرفة":"Room").click();
    await gone(true);
    await asked();
    await shut();
    await reopen();
    await gone(true);

    // The panel closes before the answer, and somebody else is here when it opens again.
    for(const first of [true,false]) for(const deleting of [false,true]) {
      if(deleting) await asked();
      await holdAnswer(page,"/room");
      await (deleting?discard:out).click();
      await answerHeld(page);
      await shut();
      await beCalled("erin");
      if(first) await reopen();
      await giveAnswer(page);
      await page.waitForTimeout(300);
      assert.equal(await suggestion.evaluate(field=>(field as HTMLElement).hidden),true);
      if(!first) await reopen();
      await gone(true);
      await beCalled("dave");
    }

    // Somebody else has signed in elsewhere, or nobody can tell, when this window is looked at again.
    await asked();
    await beCalled("erin");
    await focus();
    await said("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    await gone();
    assert.equal(await leave.count(),1);
    await beCalled("dave");
    await asked();
    await page.route("**/v1/live/"+id+"/room",route=>route.fulfill({status:503,json:{}}),{times:1});
    await focus();
    await said("Could not check who is signed in","تعذّر التحقق من الحساب المسجّل دخوله");
    await gone();
    assert.equal(await leave.count(),0);

    // Dave still sees it and has changed nothing. What others write elsewhere is no reason to ask again.
    await asked();
    await fields(alice).last().fill("Alice goes on");
    await same(server,id,[alice,page]);
    await focus();
    await suggestion.waitFor();
    await discard.click();
    await t.waitFor(async()=>assert.equal(await suggestion.inputValue(),""));
    assert.equal(await warns(page),false);
    await out.click();
    await said("You are signed out of Maktab in this browser.","سُجّل خروجك من مكتب في هذا المتصفح.");
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("what was asked before the window got the focus decides nothing about a draft, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    const page=await person("dave",lang,"nosos","#live/"+id), out=button(page,ar?"تسجيل الخروج":"Sign out");
    await same(server,id,[alice,page]);
    const box=page.getByLabel(ar?"اقتراح كلمات أخرى":"Suggest other words"), suggestion=page.getByLabel(ar?"النص المقترح":"Suggested text");
    const discard=button(page,ar?"تجاهل هذا النص":"Discard this text"), leave=button(page,ar?"اتركها دون إرسال وسجّل الخروج":"Leave them unsent and sign out");
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const owner=()=>said("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    const focus=()=>page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    /** Every answer about who is here waits, until the test lets the oldest or all of them go. */
    const holdAll=()=>page.evaluate(()=>{
      const state=globalThis as any, real=state.fetch;
      state.waiting=[];
      state.fetch=async(...request:any[])=>{
        const answer=await real(...request);
        if(String(request[0]).endsWith("/room")) await new Promise<void>(go=>{ state.waiting.push(go); });
        return answer;
      };
      state.free=()=>{ state.fetch=real; for(const go of state.waiting.splice(0)) go(); };
    });
    const held=(count:number)=>page.waitForFunction(count=>(globalThis as any).waiting.length===count,count);
    const next=()=>page.evaluate(()=>{ (globalThis as any).waiting.shift()(); }), free=()=>page.evaluate(()=>{ (globalThis as any).free(); });
    const hidden=async()=>assert.deepEqual([await suggestion.isVisible(),await discard.count(),await suggestion.inputValue(),await warns(page)],[false,0,"one",true]);
    await fields(page).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });
    await box.check();
    await suggestion.fill("one");
    await box.uncheck();

    // Before it is shown. The server said that it is Dave, and Erin looks at the window by then.
    await holdAll();
    await out.click();
    await held(1);
    await beCalled("erin");
    await focus();
    await next();
    await held(1);
    await hidden();
    await free();
    await owner();
    await hidden();
    assert.equal(await leave.count(),1);

    // The other way round: the no was for Erin, and Dave is back.
    await holdAll();
    await out.click();
    await held(1);
    await beCalled("dave");
    await focus();
    await next();
    await held(1);
    await hidden();
    await free();
    await discard.waitFor();
    assert.ok(await suggestion.isVisible());

    // Before it is deleted. What is on the screen is asked about as well.
    await holdAll();
    await discard.click();
    await held(1);
    await beCalled("erin");
    await focus();
    await held(2);
    await next();
    await held(2);
    assert.deepEqual([await suggestion.inputValue(),await warns(page)],["one",true]);
    await free();
    await owner();
    await suggestion.waitFor({state:"hidden"});
    await hidden();

    // Dave only looked elsewhere for a moment, both times.
    await beCalled("dave");
    await holdAll();
    await out.click();
    await held(1);
    await focus();
    await next();
    await held(1);
    await hidden();
    await free();
    await discard.waitFor();
    assert.ok(await suggestion.isVisible());
    await holdAll();
    await discard.click();
    await held(1);
    await focus();
    await held(2);
    await next();
    await held(2);
    assert.equal(await suggestion.inputValue(),"one");
    await free();
    await t.waitFor(async()=>assert.equal(await suggestion.inputValue(),""));
    assert.equal(await warns(page),false);
    await out.click();
    await said("You are signed out of Maktab in this browser.","سُجّل خروجك من مكتب في هذا المتصفح.");
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("a hidden suggestion is shown again only to its writer, and no stale refusal signs anybody out, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    const page=await person("dave",lang,"nosos","#live/"+id), out=button(page,ar?"تسجيل الخروج":"Sign out");
    await same(server,id,[alice,page]);
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true}), add=button(page,ar?"تعليق":"Comment");
    const box=page.getByLabel(ar?"اقتراح كلمات أخرى":"Suggest other words"), suggestion=page.getByLabel(ar?"النص المقترح":"Suggested text");
    const leave=button(page,ar?"اتركها دون إرسال وسجّل الخروج":"Leave them unsent and sign out");
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const owner=()=>said("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا"), changed=()=>said("The document changed meanwhile.","تغيّر المستند في هذه الأثناء.");
    const focus=()=>page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    const select=(end:number)=>fields(page).nth(1).evaluate((area:HTMLTextAreaElement,end)=>{ area.focus(); area.setSelectionRange(0,end); area.dispatchEvent(new Event("select")); },end);
    /** Every answer about who is here waits, until the test lets the newest or all of them go. */
    const holdAll=()=>page.evaluate(()=>{
      const state=globalThis as any, real=state.fetch;
      state.waiting=[];
      state.fetch=async(...request:any[])=>{
        const answer=await real(...request);
        if(String(request[0]).endsWith("/room")) await new Promise<void>(go=>{ state.waiting.push(go); });
        return answer;
      };
      state.free=()=>{ state.fetch=real; for(const go of state.waiting.splice(0)) go(); };
    });
    const held=(count:number)=>page.waitForFunction(count=>(globalThis as any).waiting.length===count,count);
    const newest=()=>page.evaluate(()=>{ (globalThis as any).waiting.pop()(); }), free=()=>page.evaluate(()=>{ (globalThis as any).free(); });
    /** The words are there, for nobody to see, and no part of a comment. */
    const hidden=async(checked=false)=>assert.deepEqual([await suggestion.isVisible(),await suggestion.inputValue(),await box.isChecked(),await warns(page)],[false,"one",checked,true]);
    let logouts=0;
    page.on("request",req=>{ if(req.url().endsWith("/v1/live/signout")) logouts++; });
    await select(4);
    await box.check();
    await suggestion.fill("one");
    await box.uncheck();
    await hidden();

    // Erin was refused, and tries the box. Selecting other words while it is asked brings nothing back.
    await beCalled("erin");
    await out.click();
    await owner();
    await hidden();
    await holdAll();
    await box.click();
    await held(1);
    await hidden(true);
    await select(2);
    await select(4);
    await hidden(true);
    // Until it is known, no comment goes out with words that nobody has seen.
    await comment.fill("without looking");
    await add.click();
    await changed();
    await comment.fill("");
    await free();
    await owner();
    await hidden();
    assert.equal(await leave.count(),1);

    // Nobody can tell who is here.
    await beCalled("dave");
    await page.route("**/v1/live/"+id+"/room",route=>route.fulfill({status:503,json:{}}),{times:1});
    await box.click();
    await said("Could not check who is signed in","تعذّر التحقق من الحساب المسجّل دخوله");
    await hidden();
    assert.equal(await leave.count(),0);

    // The yes was for Dave, and Erin looks at the window by then.
    await holdAll();
    await box.click();
    await held(1);
    await beCalled("erin");
    await focus();
    await newest();
    await held(1);
    await hidden(true);
    await free();
    await owner();
    await hidden();

    // Another choice while it is asked counts, and so does a panel that was closed.
    await beCalled("dave");
    await holdAll();
    await box.click();
    await held(1);
    await box.click();
    await free();
    await page.waitForTimeout(300);
    await hidden();
    await holdAll();
    await box.click();
    await held(1);
    await page.evaluate(()=>{ document.querySelector(".live-content")!.closest("dialog")!.close(); });
    await page.locator("#liveShare").click();
    await free();
    await t.waitFor(async()=>assert.equal(await box.isChecked(),false));
    await hidden();

    // Two checks are refused for Erin. Before the older answer arrives Dave is back: it is not about him.
    await beCalled("erin");
    await out.click();
    await owner();
    await holdAll();
    await leave.click();
    await held(1);
    await box.click();
    await held(2);
    await newest();
    await owner();
    await beCalled("dave");
    await focus();
    await free();
    await changed();
    await page.waitForTimeout(300);
    await hidden();
    assert.equal(logouts,0);
    await page.locator('output[data-state="saved"]').waitFor();

    // Dave himself sees his words again. Nothing has to be asked while they were only put aside.
    await box.click();
    await suggestion.waitFor();
    assert.deepEqual([await suggestion.inputValue(),await box.isChecked()],["one",true]);
    await comment.fill("with a reason");
    await add.click();
    await alice.locator("article").getByText("with a reason").waitFor();
    assert.equal(server.stored(id).threads()[0].suggestion,"one");
    await t.waitFor(async()=>assert.equal(await warns(page),false));
    await out.click();
    await said("You are signed out of Maktab in this browser.","سُجّل خروجك من مكتب في هذا المتصفح.");
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("what somebody is writing goes from the screen when a check fails, and comes back to its writer, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    const page=await person("dave",lang,"nosos","#live/"+id), out=button(page,ar?"تسجيل الخروج":"Sign out");
    await same(server,id,[alice,page]);
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true}), add=button(page,ar?"تعليق":"Comment"), reply=page.locator("article").getByPlaceholder(ar?"اكتب ردًا":"Write a reply");
    const box=page.getByLabel(ar?"اقتراح كلمات أخرى":"Suggest other words"), suggestion=page.getByLabel(ar?"النص المقترح":"Suggested text"), show=button(page,ar?"إظهار ما كان يُكتب":"Show what was being written");
    const leave=button(page,ar?"اتركها دون إرسال وسجّل الخروج":"Leave them unsent and sign out");
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const owner=()=>said("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    const select=()=>fields(page).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });
    const words=async()=>assert.deepEqual([await comment.inputValue(),await suggestion.inputValue(),await reply.inputValue(),await box.isChecked(),await warns(page)],["a comment","a suggestion","a reply",true,true]);
    const gone=async()=>{
      await show.waitFor();
      assert.deepEqual([await comment.isVisible(),await suggestion.isVisible(),await reply.isVisible(),await box.isVisible(),await add.isVisible()],[false,false,false,false,false]);
      await words();
    };
    const back=async()=>{
      for(const field of [comment,suggestion,reply]) await field.waitFor();
      assert.equal(await show.isVisible(),false);
      await words();
    };
    await select();
    await comment.fill("first");
    await add.click();
    await reply.waitFor();
    await saved(page);
    await select();
    await box.check();
    await suggestion.fill("a suggestion");
    await comment.fill("a comment");
    await reply.fill("a reply");
    const posts=server.posts();

    // Dave goes to another tab of the panel and away. Erin is refused there, and comes back to this one.
    await tab(page,ar?"الأشخاص":"People").click();
    await beCalled("erin");
    await out.click();
    await owner();
    await leave.waitFor();
    await tab(page,ar?"الغرفة":"Room").click();
    await gone();
    // Asking for it is no proof, and neither is that nobody can tell.
    await show.click();
    await owner();
    await gone();
    await page.route("**/v1/live/"+id+"/room",route=>route.fulfill({status:503,json:{}}),{times:1});
    await show.click();
    await said("Could not check who is signed in","تعذّر التحقق من الحساب المسجّل دخوله");
    await gone();
    // What others write meanwhile brings nothing back either.
    await fields(alice).last().fill("Alice goes on");
    await same(server,id,[alice,page]);
    await gone();

    // An answer for Dave that arrives after the panel was closed shows nothing to whoever opens it.
    await beCalled("dave");
    await holdAnswer(page,"/room");
    await show.click();
    await answerHeld(page);
    await page.evaluate(()=>{ document.querySelector(".live-content")!.closest("dialog")!.close(); });
    await beCalled("erin");
    await page.locator("#liveShare").click();
    await giveAnswer(page);
    await page.waitForTimeout(300);
    await gone();

    // Dave himself gets it with the button, and also by looking at the window again.
    await beCalled("dave");
    await show.click();
    await back();
    await beCalled("erin");
    await out.click();
    await owner();
    await gone();
    await beCalled("dave");
    await page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    await back();

    // All of it can still be sent, as it was meant.
    assert.equal(server.posts(),posts);
    await add.click();
    await alice.locator("article").getByText("a comment").waitFor();
    await reply.first().waitFor();
    const first=page.locator("article").filter({hasText:"first"}).getByPlaceholder(ar?"اكتب ردًا":"Write a reply");
    assert.equal(await first.inputValue(),"a reply");
    await first.press("Enter");
    await alice.locator("article").getByText("a reply").waitFor();
    assert.deepEqual(server.stored(id).threads().map((thread:any)=>thread.suggestion).filter(Boolean),["a suggestion"]);
    await t.waitFor(async()=>assert.equal(await warns(page),false),{timeout:10000});
    await out.click();
    await said("You are signed out of Maktab in this browser.","سُجّل خروجك من مكتب في هذا المتصفح.");
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("a refusal does not sign out the writer who is back, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    const page=await person("dave",lang,"nosos","#live/"+id), out=button(page,ar?"تسجيل الخروج":"Sign out");
    await same(server,id,[alice,page]);
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true}), show=button(page,ar?"إظهار ما كان يُكتب":"Show what was being written");
    const leave=button(page,ar?"اتركها دون إرسال وسجّل الخروج":"Leave them unsent and sign out");
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const owner=()=>said("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    let logouts=0;
    page.on("request",req=>{ if(req.url().endsWith("/v1/live/signout")) logouts++; });
    await comment.fill("a draft");

    // The no is for Erin. She closes the panel before it arrives, and Dave opens it again.
    for(const leaving of [false,true]) {
      await beCalled("erin");
      if(leaving) {
        await out.click();
        await owner();
      }
      await holdAnswer(page,"/room");
      await (leaving?leave:out).click();
      await answerHeld(page);
      await page.evaluate(()=>{ document.querySelector(".live-content")!.closest("dialog")!.close(); });
      await beCalled("dave");
      await page.locator("#liveShare").click();
      await giveAnswer(page);
      await page.waitForTimeout(500);
      assert.deepEqual([logouts,await leave.count(),await comment.inputValue(),await warns(page)],[0,0,"a draft",true]);
      await page.locator('output[data-state="saved"]').waitFor();
      // The panel asked about Dave when it opened, and the old no may have come after that.
      if(await show.isVisible()) await show.click();
      await comment.waitFor();
    }

    // Dave is back after the no has arrived, and before anybody is signed out.
    await beCalled("erin");
    await out.click();
    await owner();
    await page.route("**/v1/live/"+id+"/room",async route=>{
      const response=await route.fetch();
      await beCalled("dave");
      await route.fulfill({response});
    },{times:1});
    await leave.click();
    await said("The document changed meanwhile.","تغيّر المستند في هذه الأثناء.");
    assert.equal(logouts,0);
    await button(page,ar?"فتح المستند من جديد":"Open the document again").click();
    await saved(page);
    await comment.waitFor();
    assert.equal(await comment.inputValue(),"a draft");
    await comment.fill("");
    await out.click();
    await said("You are signed out of Maktab in this browser.","سُجّل خروجك من مكتب في هذا المتصفح.");
    assert.equal(logouts,1);
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("a tab with something that is not entered is not closed without a word, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("jadawel",fixture("sales-ar-light.xlsx"));
    server.grant(id,"dave","editor");
    const page=await person("dave",lang,"jadawel","#live/"+id);
    await saved(page);
    const value=page.locator('.live-tools input[maxlength="10666"]'), name=page.locator("input.live-where").nth(1);
    const cell=()=>server.stored(id).list()[0].attrs["c:40:7"];
    assert.equal(await warns(page),false);
    await page.locator('td[data-cell="40,7"]').click();
    await page.keyboard.press("7");
    assert.deepEqual([await value.inputValue(),await warns(page)],["7",true]);

    // The other tab says what has to be done here before it is closed.
    const other=await page.context().newPage();
    other.setDefaultTimeout(15000);
    await other.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
    await saved(other);
    await button(other,ar?"تسجيل الخروج":"Sign out").click();
    const told=other.locator(".live-message").filter({hasText:ar?"علامة تبويب أخرى":"open in another tab"});
    await told.waitFor();
    assert.match(await told.innerText(),/Enter[^]*Escape/);
    await other.close();

    await value.press("Escape");
    assert.equal(await warns(page),false);
    await page.keyboard.press("7");
    await value.press("Enter");
    await t.waitFor(()=>assert.equal(cell(),"7"),{timeout:10000});
    await saved(page);
    assert.equal(await warns(page),false);

    // The focus goes for a moment while the page is paused, and somebody else writes meanwhile.
    const before=await name.inputValue();
    await name.focus();
    await page.keyboard.press("End");
    await page.keyboard.type("ع");
    assert.equal(await warns(page),true);
    const paused=(on:boolean)=>page.locator(".live-content").evaluate(async(el,on)=>{
      (el as HTMLElement).inert=on;
      for(let i=0;i<3;i++) await new Promise(requestAnimationFrame);
    },on);
    await paused(true);
    await alice.locator('td[data-cell="41,7"]').click();
    await alice.keyboard.press("8");
    await alice.keyboard.press("Enter");
    await page.locator('td[data-cell="41,7"]').filter({hasText:"8"}).waitFor();
    await paused(false);
    assert.deepEqual([await name.inputValue(),server.stored(id).list()[0].attrs.name,await warns(page)],[before+"ع",before,true]);
    await name.focus();
    await page.keyboard.press("Tab");
    await t.waitFor(()=>assert.equal(server.stored(id).list()[0].attrs.name,before+"ع"),{timeout:10000});
    await saved(page);
    assert.equal(await warns(page),false);
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("what was typed and not entered is not lost by signing out, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("jadawel",fixture("sales-ar-light.xlsx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), out=button(page,ar?"تسجيل الخروج":"Sign out");
    await saved(page);
    const leave=button(page,ar?"اتركها دون إرسال وسجّل الخروج":"Leave them unsent and sign out"), value=page.locator('.live-tools input[maxlength="10666"]'), name=page.locator("input.live-where").nth(1);
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const entry=()=>said("Something that you typed in this document was not entered yet.","كتبت شيئًا في هذا المستند ولم تُدخله بعد.");
    const focused=(field:typeof value)=>t.waitFor(async()=>assert.ok(await field.evaluate(el=>el===document.activeElement)));
    const cell=()=>server.stored(id).list()[0].attrs["c:40:7"];
    const start=async(key:string)=>{
      await page.locator('td[data-cell="40,7"]').click();
      await page.keyboard.press(key);
      assert.equal(await value.inputValue(),key);
    };
    const quiet=()=>page.locator(".live-message").evaluate(el=>{ el.replaceChildren(); });
    let logouts=0;
    page.on("request",req=>{ if(req.url().endsWith("/v1/live/signout")) logouts++; });

    // One character is in no event that a browser reports as a change.
    await start("7");
    await out.click();
    await entry();
    await focused(value);
    assert.deepEqual([await value.inputValue(),cell(),logouts],["7",undefined,0]);
    await page.keyboard.press("Enter");
    await t.waitFor(()=>assert.equal(cell(),"7"));
    await saved(page);

    // The same when the button is reached without leaving the field, also for a word that is being composed.
    await quiet();
    await page.locator('td[data-cell="40,7"]').click();
    await value.focus();
    await value.evaluate((field:HTMLInputElement)=>{
      field.dispatchEvent(new CompositionEvent("compositionstart",{bubbles:true}));
      field.setRangeText("ع",0,field.value.length,"end");
      field.dispatchEvent(new InputEvent("input",{bubbles:true,isComposing:true,inputType:"insertCompositionText",data:"ع"}));
    });
    await out.evaluate((el:HTMLElement)=>el.click());
    await entry();
    assert.deepEqual([await value.inputValue(),cell(),logouts,await warns(page)],["ع","7",0,true]);
    // The word is complete, and the cell is still not entered.
    await value.evaluate(field=>{ field.dispatchEvent(new CompositionEvent("compositionend",{bubbles:true,data:"ع"})); });
    await quiet();
    await out.evaluate((el:HTMLElement)=>el.click());
    await entry();
    await focused(value);
    assert.equal(await value.inputValue(),"ع");
    await page.keyboard.press("Escape");
    assert.deepEqual([await value.inputValue(),cell(),await warns(page)],["7","7",false]);
    await quiet();
    const before=await name.inputValue();
    await name.focus();
    await page.keyboard.press("End");
    await page.keyboard.type("x");
    // Neither a press from a script nor one with the pointer enters it.
    for(const press of [()=>out.evaluate((el:HTMLElement)=>el.click()),()=>out.click()]) {
      await quiet();
      await press();
      await entry();
      await focused(name);
      assert.deepEqual([await name.inputValue(),server.stored(id).list()[0].attrs.name,logouts],[before+"x",before,0]);
    }
    await page.keyboard.press("Tab");
    await t.waitFor(()=>assert.equal(server.stored(id).list()[0].attrs.name,before+"x"));
    await saved(page);

    // Erin is here by now. She is not asked to enter it, and it is not lost either.
    await quiet();
    await start("5");
    await beCalled("erin");
    await out.click();
    await said("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    await leave.click();
    await said("You are signed out of Maktab in this browser.","سُجّل خروجك من مكتب في هذا المتصفح.");
    assert.deepEqual([(await kept(page)).length,cell(),logouts],[1,"7",1]);
    await beCalled("dave");
    const back=await page.context().newPage();
    back.setDefaultTimeout(15000);
    await back.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
    await saved(back);
    await t.waitFor(()=>assert.equal(cell(),"5"));

    // Escape takes it back, and then nothing keeps anybody from leaving.
    await back.locator('td[data-cell="40,7"]').click();
    await back.keyboard.press("9");
    await button(back,ar?"تسجيل الخروج":"Sign out").click();
    await back.locator(".live-message").filter({hasText:ar?"ولم تُدخله بعد":"was not entered yet"}).waitFor();
    await t.waitFor(async()=>assert.ok(await back.locator('.live-tools input[maxlength="10666"]').evaluate(el=>el===document.activeElement)));
    await back.keyboard.press("Escape");
    await button(back,ar?"تسجيل الخروج":"Sign out").click();
    await back.locator(".live-message").filter({hasText:ar?"سُجّل خروجك من مكتب في هذا المتصفح.":"You are signed out of Maktab in this browser."}).waitFor();
    assert.equal(cell(),"5");
    await well(alice,page,back);
  });

  for(const lang of ["en","ar"]) await t.test("what is not entered or not sent is covered in the whole document until its writer is here, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("jadawel",fixture("sales-ar-light.xlsx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), out=button(page,ar?"تسجيل الخروج":"Sign out");
    await saved(page);
    const show=button(page,ar?"إظهار ما كان يُكتب":"Show what was being written"), leave=button(page,ar?"اتركها دون إرسال وسجّل الخروج":"Leave them unsent and sign out");
    const value=page.locator('.live-tools input[maxlength="10666"]'), name=page.locator("input.live-where").nth(1), at=(place:string)=>page.locator('td[data-cell="'+place+'"]');
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const owner=()=>said("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    const focus=()=>page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    const attrs=()=>server.stored(id).list()[0].attrs;
    const press=()=>out.evaluate((el:HTMLElement)=>el.click());
    /** Nothing of the document can be seen or used, and what was typed is still in its field. */
    const covered=async(field:typeof value,text:string)=>{
      await show.waitFor();
      assert.deepEqual(await page.evaluate(()=>[".live-content","aside"].map(part=>{
        const el=document.querySelector("dialog.live-panel > "+part) as HTMLElement;
        return [el.inert,el.getClientRects().length];
      })),[[true,0],[true,0]]);
      assert.equal(await field.evaluate((el:HTMLElement)=>{ el.focus(); return el===document.activeElement; }),false);
      assert.deepEqual([await field.inputValue(),await warns(page)],[text,true]);
    };
    const back=async(field:typeof value,text:string)=>{
      await field.waitFor();
      assert.deepEqual([await show.isVisible(),await field.inputValue(),await warns(page)],[false,text,true]);
    };

    // The first character of a cell. Erin is refused, and neither asking for it nor no answer shows it.
    await at("40,7").click();
    await page.keyboard.press("5");
    await beCalled("erin");
    await out.click();
    await owner();
    await leave.waitFor();
    await covered(value,"5");
    await show.click();
    await owner();
    await covered(value,"5");
    await page.route("**/v1/live/"+id+"/room",route=>route.fulfill({status:503,json:{}}),{times:1});
    await show.click();
    await said("Could not check who is signed in","تعذّر التحقق من الحساب المسجّل دخوله");
    await covered(value,"5");
    // What others write meanwhile changes nothing about it.
    await alice.locator('td[data-cell="41,7"]').click();
    await alice.keyboard.press("8");
    await alice.keyboard.press("Enter");
    await t.waitFor(async()=>assert.equal(await at("41,7").textContent(),"8"),{timeout:10000});
    await covered(value,"5");
    // Dave goes on where he was.
    await beCalled("dave");
    await show.click();
    await back(value,"5");
    assert.ok(await value.evaluate(el=>el===document.activeElement));
    assert.equal(attrs()["c:40:7"],undefined);
    await page.keyboard.press("Enter");
    await t.waitFor(()=>assert.equal(attrs()["c:40:7"],"5"),{timeout:10000});
    await saved(page);

    // A field that counts when it is left does not count because it was covered.
    const before=await name.inputValue();
    await name.focus();
    await page.keyboard.press("End");
    await page.keyboard.type("ع");
    await beCalled("erin");
    await press();
    await owner();
    await covered(name,before+"ع");
    // The keys for undoing do not reach it either.
    await page.keyboard.press("ControlOrMeta+z");
    await page.waitForTimeout(300);
    await covered(name,before+"ع");
    assert.equal(attrs().name,before);
    await beCalled("dave");
    await focus();
    await back(name,before+"ع");
    await name.focus();
    await page.keyboard.press("Tab");
    await t.waitFor(()=>assert.equal(attrs().name,before+"ع"),{timeout:10000});
    await saved(page);

    // Nobody was refused here. The panel was closed, and somebody else opens it.
    await at("42,7").click();
    await page.keyboard.press("6");
    await page.evaluate(()=>{ document.querySelector(".live-content")!.closest("dialog")!.close(); });
    await beCalled("erin");
    await page.locator("#liveShare").click();
    await covered(value,"6");
    await page.waitForTimeout(300);
    await covered(value,"6");
    await beCalled("dave");
    await focus();
    await back(value,"6");

    // It is entered, and the room does not have it yet: it is in the cell, and in every copy.
    await page.evaluate(()=>{ WebSocket.prototype.send=()=>{}; });
    await value.focus();
    await page.keyboard.press("Enter");
    await page.locator('output[data-state="local"]').waitFor();
    assert.equal(await at("42,7").textContent(),"6");
    await beCalled("erin");
    await out.click();
    await said("The document is not fully saved yet.","لم يكتمل حفظ المستند بعد.");
    await button(page,ar?"حفظ نسخة منها أو تجاهلها":"Save a copy or discard them").click();
    await owner();
    await show.waitFor();
    assert.deepEqual([await at("42,7").isVisible(),await page.getByRole("radiogroup").count()],[false,0]);
    await beCalled("dave");
    await focus();
    await at("42,7").waitFor();
    await page.evaluate(()=>{ document.querySelector(".live-content")!.closest("dialog")!.close(); });
    await beCalled("erin");
    await page.locator("#liveShare").click();
    await show.waitFor();
    await page.waitForTimeout(300);
    assert.equal(await at("42,7").isVisible(),false);

    // She can go, and nothing of it is lost.
    await show.click();
    await owner();
    await leave.click();
    await said("You are signed out of Maktab in this browser.","سُجّل خروجك من مكتب في هذا المتصفح.");
    assert.equal(await page.locator("dialog .live-content").isVisible(),true);
    assert.deepEqual([(await kept(page)).length,attrs()["c:42:7"]],[1,undefined]);
    await beCalled("dave");
    const next=await page.context().newPage();
    next.setDefaultTimeout(15000);
    await next.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
    await saved(next);
    await t.waitFor(()=>assert.equal(attrs()["c:42:7"],"6"),{timeout:10000});
    await well(alice,page,next);
  });

  for(const lang of ["en","ar"]) await t.test("no export gives unsent edits to anybody but their writer, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("jadawel",fixture("sales-ar-light.xlsx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"editor");
    const page=await person("dave",lang,"jadawel"), room="**/v1/live/"+id+"/room";
    // The panel fixture has no compiled engines. The native format is offered, and needs none to be refused.
    await page.addInitScript(()=>{
      let set:any;
      Object.defineProperty(globalThis,"maktabManifest",{configurable:true,get:()=>set,set:({json})=>{
        const manifest=JSON.parse(json);
        manifest.workers.jadawel="/unused.js";
        set={json:JSON.stringify(manifest)};
      }});
    });
    // The panel reads the address only once, when the page begins.
    await anew(page,server.origin+"/"+lang+"/jadawel#live/"+id);
    await saved(page);
    const at=(place:string)=>page.locator('td[data-cell="'+place+'"]'), cell=at("42,7"), comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection");
    const show=button(page,ar?"إظهار ما كان يُكتب":"Show what was being written");
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const owner=()=>said("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    const primary=(format:string)=>button(page,(ar?"تصدير ":"Export ")+format), clean=button(page,ar?"حفظ نسخة بدون سجلّ":"Save a copy without history");
    const local=()=>page.locator('output[data-state="local"]').waitFor();
    const close=()=>page.evaluate(()=>{ document.querySelector(".live-content")!.closest("dialog")!.close(); });
    const has=(text:string)=>text.includes('"c:42:7":"6"');
    let files=0;
    page.on("download",()=>{ files++; });
    /** Dave is here again, and nothing of what he wrote is gone. */
    const back=async()=>{
      await beCalled("dave");
      await page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
      await cell.waitFor();
      await show.waitFor({state:"hidden"});
      await local();
      assert.deepEqual([await cell.textContent(),await comment.inputValue(),(await kept(page)).length,await warns(page)],["6","draft words",1,true]);
    };
    /** The document is covered, and what was not sent still waits. */
    const refused=async()=>{
      await owner();
      await show.waitFor();
      assert.deepEqual([await cell.isVisible(),await comment.inputValue(),(await kept(page)).length],[false,"draft words",1]);
    };

    // A copy of what the room has needs no answer about who is here.
    await radio(page,"JSON").click();
    await page.evaluate(()=>{
      const state=globalThis as any;
      // Not on the window itself: that has a `closed` of its own, which nobody can set.
      const file=state.file={written:0,closed:0,aborted:0};
      state.text="";
      state.showSaveFilePicker=()=>new Promise(done=>{ state.choose=()=>{
        let bytes=new Uint8Array();
        done({
          createWritable:async()=>({
            write:async(data:Uint8Array)=>{ bytes=data.slice(); file.written++; await state.writing?.(); },
            close:async()=>{ state.text=new TextDecoder().decode(bytes); file.closed++; },
            abort:async()=>{ file.aborted++; },
          }),
          getFile:async()=>({arrayBuffer:async()=>bytes.buffer}),
        });
      }; });
    });
    const open=async()=>{ await primary("JSON").click(); await page.waitForFunction(()=>(globalThis as any).choose); };
    const choose=()=>page.evaluate(()=>{ const state=globalThis as any, {choose}=state; state.choose=null; choose(); });
    const counts=()=>page.evaluate(()=>{ const {written,closed,aborted}=(globalThis as any).file; return [written,closed,aborted]; });
    const until=(name:string,count:number)=>page.waitForFunction(([name,count])=>(globalThis as any).file[name as string]===count,[name,count] as const);
    await page.route(room,route=>route.fulfill({status:503,json:{}}));
    await open();
    await choose();
    await until("closed",1);
    await page.unroute(room);
    assert.equal(has(await page.evaluate(()=>(globalThis as any).text)),false);

    // The edit is written while the window for the file is open, and then the account changes.
    await comment.fill("draft words");
    await open();
    // Nothing reaches the room from here on. Without its pings the page would take the connection for dead.
    await page.evaluate(()=>{ WebSocket.prototype.send=()=>{}; WebSocket.prototype.close=()=>{}; });
    await cell.click();
    await page.keyboard.press("6");
    await page.keyboard.press("Enter");
    await local();
    await beCalled("erin");
    await choose();
    await refused();
    assert.deepEqual(await counts(),[1,1,1]);

    // Its writer gets it, and it goes on waiting for the room.
    await back();
    await open();
    await choose();
    await until("closed",2);
    assert.ok(has(await page.evaluate(()=>(globalThis as any).text)));
    await back();

    // The account changes while the window is open, and while the file is being written.
    await open();
    await beCalled("erin");
    await choose();
    await refused();
    assert.deepEqual(await counts(),[2,2,2]);
    await back();
    await page.evaluate(()=>{ const state=globalThis as any; state.writing=()=>new Promise<void>(done=>{ state.go=done; }); });
    await open();
    await choose();
    await until("written",3);
    await beCalled("erin");
    await page.evaluate(()=>{ const state=globalThis as any; state.writing=null; state.go(); });
    await refused();
    assert.deepEqual(await counts(),[3,2,3]);
    await back();

    // An export ends with the panel, also if its writer opens that again.
    await open();
    await close();
    await page.locator("#liveShare").click();
    await back();
    await choose();
    await until("aborted",4);
    assert.deepEqual(await counts(),[3,2,4]);

    // The same for downloads, in every format. First for the writer.
    await allowDownloads(page);
    for(const out of [primary("JSON"),clean]) {
      const [download]=await Promise.all([page.waitForEvent("download"),out.click()]);
      assert.ok(has(readFileSync(await download.path(),"utf8")));
    }
    await radio(page,"ODS").click();
    const [sheet]=await Promise.all([page.waitForEvent("download"),primary("ODS").click()]);
    assert.equal(readFileSync(await sheet.path()).subarray(0,2).toString(),"PK");
    assert.equal(files,3);
    await back();
    let sources=0;
    page.on("request",request=>{ if(request.url().endsWith("/source")) sources++; });
    for(const [format,out] of [["JSON",primary("JSON")],["JSON",clean],["ODS",primary("ODS")],["XLSX",primary("XLSX")],["XLSX",clean]] as const) {
      await radio(page,format).click();
      await beCalled("erin");
      await out.click();
      await refused();
      await back();
    }
    // Nobody can tell who is here.
    await radio(page,"JSON").click();
    await page.route(room,route=>route.fulfill({status:503,json:{}}),{times:1});
    await primary("JSON").click();
    await said("Could not check who is signed in","تعذّر التحقق من الحساب المسجّل دخوله");
    await show.waitFor();
    await back();

    /** What happens after the server has given this answer, and before the page has it. */
    const during=async(nth:number,turn:()=>Promise<unknown>)=>{
      let seen=0;
      await page.route(room,async route=>{
        if(++seen!==nth) return route.continue();
        const response=await route.fetch();
        await turn();
        await route.fulfill({response});
      });
    };
    // The first yes was for Dave. Right before the file it is asked again.
    await during(1,()=>beCalled("erin"));
    await primary("JSON").click();
    await refused();
    await page.unroute(room);
    await back();
    // That last yes is worth nothing once the panel was closed.
    let closed=()=>{};
    const gone=new Promise<void>(resolve=>{ closed=resolve; });
    await during(2,async()=>{ await close(); closed(); });
    await primary("JSON").click();
    await gone;
    await page.waitForTimeout(500);
    await page.unroute(room);
    await page.locator("#liveShare").click();
    await back();
    assert.deepEqual([files,sources],[3,0]);

    // All of it is still there for its writer, and reaches the room.
    assert.equal(server.stored(id).list()[0].attrs["c:42:7"],undefined);
    const next=await page.context().newPage();
    next.setDefaultTimeout(15000);
    await page.close();
    await next.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
    await saved(next);
    await t.waitFor(()=>assert.equal(server.stored(id).list()[0].attrs["c:42:7"],"6"),{timeout:10000});
    await well(alice,next);
  });

  for(const lang of ["en","ar"]) await t.test("edits that ended with the right to edit are only for their writer until the room's document is here, in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("jadawel",fixture("sales-ar-light.xlsx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), cell=page.locator('td[data-cell="42,7"]');
    await saved(page);
    await allowDownloads(page);
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const show=button(page,ar?"إظهار ما كان يُكتب":"Show what was being written"), json=button(page,(ar?"تصدير ":"Export ")+"JSON");
    const focus=()=>page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    let files=0;
    page.on("download",()=>{ files++; });
    const file=async()=>{ const [copy]=await Promise.all([page.waitForEvent("download"),json.click()]); return readFileSync(await copy.path(),"utf8"); };
    server.offline("dave");
    await page.locator('output[data-state="offline"]').waitFor();
    await cell.click();
    await page.keyboard.press("6");
    await page.keyboard.press("Enter");
    await t.waitFor(async()=>assert.equal((await kept(page)).length,1));
    // He may only watch by now, and the document of the room is on its way.
    const arrived=Promise.withResolvers<void>(), go=Promise.withResolvers<void>();
    await page.route("**/v1/live/"+id+"/projection",async route=>{ arrived.resolve(); await go.promise; await route.fallback(); });
    server.grant(id,"dave","viewer");
    server.online("dave");
    await page.evaluate(()=>{ window.dispatchEvent(new Event("online")); });
    await arrived.promise;
    await t.waitFor(async()=>assert.equal((await kept(page)).length,0));
    assert.equal(await cell.textContent(),"6");
    await radio(page,"JSON").click();

    // Somebody else gets no file, and the document is covered, also when the panel is opened again.
    await beCalled("erin");
    await json.click();
    await page.locator(".live-message").filter({hasText:ar?"سجّل الدخول بالحساب الذي كتب هذا":"Sign in with the account that wrote this"}).waitFor();
    await show.waitFor();
    await page.evaluate(()=>{ document.querySelector(".live-content")!.closest("dialog")!.close(); });
    await page.locator("#liveShare").click();
    await page.waitForTimeout(300);
    assert.deepEqual([await show.isVisible(),await cell.isVisible(),files],[true,false,0]);
    // Its writer does.
    await beCalled("dave");
    await focus();
    await cell.waitFor();
    assert.ok((await file()).includes('"c:42:7":"6"'));

    // What the room has is for everybody who may open it, and needs no such answer.
    go.resolve();
    await t.waitFor(async()=>assert.equal(await cell.textContent(),""));
    await radio(page,"JSON").click();
    await page.route("**/v1/live/"+id+"/room",route=>route.fulfill({status:503,json:{}}));
    assert.ok(!(await file()).includes('"c:42:7"'));
    assert.deepEqual([files,server.stored(id).list()[0].attrs["c:42:7"]],[2,undefined]);
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("saving a recovery copy ends with the panel, and is offered again, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    server.grant(id,"bob","editor");
    const page=await person("bob",lang,"nosos","#live/"+id), canary="canary of bob";
    await same(server,id,[alice,page]);
    const card=page.getByRole("region",{name:ar?"عُثر على تعديلات لم تُرسل":"Unsent edits found"}), words=card.getByText(canary);
    const open=card.getByRole("button",{name:ar?"فتح نسخة الاسترداد":"Open recovery copy"}), save=card.getByRole("button",{name:ar?"حفظ نسخة مستقلة":"Save a separate copy"});
    const branches=()=>page.evaluate(()=>new Promise<number>((resolve,reject)=>{
      const opening=indexedDB.open("maktab-live");
      opening.onerror=()=>reject(opening.error);
      opening.onsuccess=()=>{ const count=opening.result.transaction("branches").objectStore("branches").count(); count.onsuccess=()=>{ opening.result.close(); resolve(count.result); }; };
    }));
    await page.evaluate(()=>{
      const state=globalThis as any, count=(name:string)=>{ state.count[name]=(state.count[name]??0)+1; };
      Object.assign(state,{count:{},at:"",text:""});
      /** Waits there if the test wants that. */
      const stop=(step:string)=>{ count(step); return state.at===step?new Promise<void>(go=>{ state.go=go; }):undefined; };
      state.showSaveFilePicker=async()=>{
        await stop("picker");
        let bytes=new Uint8Array();
        return {createWritable:async()=>({write:async(data:Uint8Array)=>{ bytes=data.slice(); await stop("write"); },
          close:async()=>{ state.text=new TextDecoder().decode(bytes); await stop("close"); },abort:async()=>{ count("abort"); }}),
          getFile:async()=>({arrayBuffer:async()=>bytes.buffer})};
      };
      WebSocket.prototype.send=()=>{};
    });
    await fields(page).first().fill(canary);
    await page.locator('output[data-state="local"]').waitFor();
    [...server.rooms.get(id).sockets].find((s:any)=>s.who==="bob").ws.close(4002);
    await words.waitFor();
    assert.equal(await branches(),1);
    const counts=()=>page.evaluate(()=>{ const {picker=0,write=0,close=0,abort=0}=(globalThis as any).count; return [picker,write,close,abort]; });
    const want=[[1,0,0,0],[2,1,0,1],[3,2,1,1]];
    for(const [n,step] of ["picker","write","close"].entries()) {
      await page.evaluate(step=>{ Object.assign(globalThis as any,{at:step,go:null}); },step);
      await save.click();
      await page.waitForFunction(()=>(globalThis as any).go);
      await page.evaluate(()=>{ document.querySelector(".live-content")!.closest("dialog")!.close(); });
      await page.locator("#liveShare").click();
      await words.waitFor();
      await open.waitFor();
      await page.evaluate(()=>{ const state=globalThis as any; state.at=""; state.go(); });
      await t.waitFor(async()=>assert.deepEqual(await counts(),want[n]));
      await page.waitForTimeout(300);
      assert.deepEqual([await branches(),await card.count(),await warns(page),await card.locator('output[data-state="error"]').count()],[1,1,true,0],step);
      // Whoever wrote it goes on from here.
      await open.click();
      await save.waitFor();
    }
    await save.click();
    await card.waitFor({state:"detached"});
    assert.ok((await page.evaluate(()=>(globalThis as any).text)).includes(canary));
    assert.deepEqual([await branches(),server.rooms.get(id).store.row.rev],[0,0]);
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("a draft is covered when the panel closes, and shown again only to its writer, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    const page=await person("dave",lang,"nosos","#live/"+id);
    await same(server,id,[alice,page]);
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true}), add=button(page,ar?"تعليق":"Comment"), reply=page.locator("article").getByPlaceholder(ar?"اكتب ردًا":"Write a reply");
    const box=page.getByLabel(ar?"اقتراح كلمات أخرى":"Suggest other words"), suggestion=page.getByLabel(ar?"النص المقترح":"Suggested text"), show=button(page,ar?"إظهار ما كان يُكتب":"Show what was being written");
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const focus=()=>page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    const shut=()=>page.evaluate(()=>{ document.querySelector(".live-content")!.closest("dialog")!.close(); });
    const reopen=()=>page.locator("#liveShare").click();
    const select=()=>fields(page).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });

    // A comment that is on its way comes back when somebody else is here.
    const gate=Promise.withResolvers<void>();
    await page.route("**/v1/live/"+id+"/comments",async route=>{ await gate.promise; await route.fulfill({status:409,json:{error:"changed"}}); },{times:1});
    await select();
    await comment.fill("on its way");
    await add.click();
    await t.waitFor(async()=>assert.equal(await comment.inputValue(),""));
    await shut();
    await beCalled("erin");
    await reopen();
    gate.resolve();
    await t.waitFor(async()=>assert.equal(await comment.inputValue(),"on its way"),{timeout:10000});
    await show.waitFor();
    assert.equal(await comment.isVisible(),false);
    await beCalled("dave");
    await focus();
    await comment.waitFor();
    await select();
    await add.click();
    await reply.waitFor();
    await saved(page);

    // One of each, and nobody is refused or signs out.
    const write={
      comment:()=>comment.fill("a comment"),
      reply:()=>reply.fill("a reply"),
      suggestion:async()=>{ await select(); await box.check(); await suggestion.fill("a suggestion"); },
    }, all={comment,reply,suggestion};
    for(const what of ["comment","reply","suggestion"] as const) {
      const field=all[what];
      await write[what]();
      const text=await field.inputValue();
      // The same task closes and opens it, and then it is open again when the event arrives.
      for(const quick of [false,true]) {
        await beCalled("erin");
        if(quick) await page.evaluate(()=>{
          document.querySelector(".live-content")!.closest("dialog")!.close();
          (document.getElementById("liveShare") as HTMLButtonElement).click();
        });
        else { await shut(); await reopen(); }
        await show.waitFor();
        await page.waitForTimeout(300);
        assert.deepEqual([await show.isVisible(),await field.isVisible(),await field.inputValue(),await warns(page),await page.locator(".live-message").textContent()],[true,false,text,true,""]);
        // Dave opens it, and has to press nothing.
        await beCalled("dave");
        await shut();
        await reopen();
        await field.waitFor();
        assert.deepEqual([await show.isVisible(),await field.inputValue()],[false,text]);
      }
      await field.fill("");
      if(what==="suggestion") await box.uncheck();
    }
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("no request to sign out is sent for somebody who came back before it, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    const page=await person("dave",lang,"nosos","#live/"+id), out=button(page,ar?"تسجيل الخروج":"Sign out");
    await same(server,id,[alice,page]);
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true}), again=button(page,ar?"فتح المستند من جديد":"Open the document again");
    const leave=button(page,ar?"اتركها دون إرسال وسجّل الخروج":"Leave them unsent and sign out");
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const unsure=()=>said("The server has not confirmed the sign-out.","لم يؤكد الخادم تسجيل الخروج.");
    const refused=async()=>{
      await beCalled("erin");
      await out.click();
      await said("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    };
    const returned=async()=>{
      await again.click();
      await saved(page);
      await comment.waitFor();
      assert.deepEqual([await comment.inputValue(),await warns(page)],["a draft",true]);
    };
    let logouts=0;
    page.on("request",req=>{ if(req.url().endsWith("/v1/live/signout")) logouts++; });
    await comment.fill("a draft");

    // The last answers were about Erin: which account this is, and then that it is not the writer.
    for(const last of ["account","writer"]) {
      await refused();
      await page.evaluate(last=>{
        const real=globalThis.fetch, state=globalThis as any;
        // The first one is asked who is here before anything is put away.
        let accounts=0;
        state.answer=null;
        globalThis.fetch=async(...request)=>{
          const path=String(request[0]);
          if(path==="/v1/live") accounts++;
          const mine=accounts>1 && (last==="account"?path==="/v1/live":path.endsWith("/room"));
          if(!mine) return real(...request);
          globalThis.fetch=real;
          const answer=await real(...request);
          await new Promise<void>(go=>{ state.answer=go; });
          return answer;
        };
      },last);
      await leave.click();
      await answerHeld(page);
      assert.equal(logouts,0);
      await page.evaluate(()=>{ document.querySelector(".live-content")!.closest("dialog")!.close(); });
      await beCalled("dave");
      await page.locator("#liveShare").click();
      await giveAnswer(page);
      await said("The document changed meanwhile.","تغيّر المستند في هذه الأثناء.");
      assert.equal(logouts,0);
      await returned();
    }

    // The first request got lost, and Dave is back before the second one.
    await refused();
    await page.route("**/v1/live/signout",async route=>{ await beCalled("dave"); await route.abort(); },{times:1});
    await leave.click();
    await unsure();
    assert.equal(logouts,1);
    await returned();

    // While it is still Erin, the second one is sent.
    await refused();
    await page.route("**/v1/live/signout",route=>route.abort(),{times:1});
    await leave.click();
    await said("You are signed out of Maktab in this browser.","سُجّل خروجك من مكتب في هذا المتصفح.");
    assert.equal(logouts,3);
    server.signIn("erin");

    // Dave signs out himself, and the second request would have been about somebody else.
    await beCalled("dave");
    const own=await page.context().newPage();
    own.setDefaultTimeout(15000);
    own.on("request",req=>{ if(req.url().endsWith("/v1/live/signout")) logouts++; });
    await own.goto(server.origin+"/"+lang+"/nosos#live/"+id);
    await saved(own);
    await own.route("**/v1/live/signout",async route=>{ await beCalled("erin"); await route.abort(); },{times:1});
    await button(own,ar?"تسجيل الخروج":"Sign out").click();
    await own.locator(".live-message").filter({hasText:ar?"لم يؤكد الخادم تسجيل الخروج.":"The server has not confirmed the sign-out."}).waitFor();
    assert.equal(logouts,4);
    await well(alice,page,own);
  });

  for(const lang of ["en","ar"]) await t.test("the browser warns until the device has what somebody leaves behind, in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("jadawel",fixture("sales-ar-light.xlsx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"editor");
    const page=await person("dave",lang,"jadawel","#live/"+id);
    await saved(page);
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    await page.evaluate(()=>{
      const encrypt=SubtleCrypto.prototype.encrypt, state=globalThis as any, gate=new Promise<void>(resolve=>{ state.release=resolve; });
      SubtleCrypto.prototype.encrypt=async function(...args){ state.writing=true; await gate; return encrypt.apply(this,args); };
    });
    await page.locator('td[data-cell="40,7"]').click();
    await page.keyboard.press("5");
    await page.context().addCookies([{name:"who",value:"erin",url:server.origin}]);
    await button(page,ar?"تسجيل الخروج":"Sign out").click();
    await said("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    await button(page,ar?"اتركها دون إرسال وسجّل الخروج":"Leave them unsent and sign out").click();
    await page.waitForFunction(()=>(globalThis as any).writing);
    assert.deepEqual([await warns(page),(await kept(page)).length],[true,0]);
    // Nobody signs out in another way meanwhile, and the other tabs are not told that it is over.
    let logouts=0;
    page.on("request",req=>{ if(req.url().endsWith("/v1/live/signout")) logouts++; });
    const out=button(page,ar?"تسجيل الخروج":"Sign out");
    assert.equal(await out.getAttribute("aria-disabled"),"true");
    await out.evaluate((el:HTMLElement)=>el.click());
    await page.waitForTimeout(300);
    assert.equal(logouts,0);
    await rooms(page,"shared","held",1);
    await page.waitForTimeout(300);
    assert.equal(await warns(page),true);
    await page.evaluate(()=>(globalThis as any).release());
    await said("You are signed out of Maktab in this browser.","سُجّل خروجك من مكتب في هذا المتصفح.");
    assert.deepEqual([(await kept(page)).length,await warns(page)],[1,false]);
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) for(const how of ["another account","a namesake","a newer sign-in"]) await t.test("whoever signs in while work is put away is not signed out: "+how+", in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("jadawel",fixture("sales-ar-light.xlsx")), {store}=server.rooms.get(id);
    for(const name of ["dave","erin","carol"]) server.grant(id,name,"editor");
    if(how==="a namesake") server.namesakes("erin","carol");
    const page=await person("dave",lang,"jadawel","#live/"+id), cell=page.locator('td[data-cell="40,7"]');
    await saved(page);
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const here=()=>page.evaluate(async()=>{ const answer=await fetch("/v1/live"); return [answer.status,answer.headers.get("live-session")]; });
    let logouts=0;
    page.on("request",req=>{ if(req.url().endsWith("/v1/live/signout")) logouts++; });
    await page.evaluate(()=>{
      const encrypt=SubtleCrypto.prototype.encrypt, state=globalThis as any, gate=new Promise<void>(resolve=>{ state.release=resolve; });
      SubtleCrypto.prototype.encrypt=async function(...args){ state.writing=true; await gate; return encrypt.apply(this,args); };
    });
    const {rev}=store.row;
    await cell.click();
    await page.keyboard.press("5");
    // Erin leaves what Dave has not entered, and the device takes a long time to keep it.
    await beCalled("erin");
    await button(page,ar?"تسجيل الخروج":"Sign out").click();
    await said("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    const [,erin]=await here();
    const asked=page.waitForResponse(res=>new URL(res.url()).pathname==="/v1/live");
    await button(page,ar?"اتركها دون إرسال وسجّل الخروج":"Leave them unsent and sign out").click();
    await asked;
    await page.waitForFunction(()=>(globalThis as any).writing && document.querySelector(".live-signout")!.getAttribute("aria-disabled")==="true");
    // By then somebody else is here, who did not write it either.
    if(how==="a newer sign-in") server.renew("erin"); else await beCalled("carol");
    const now=await here();
    assert.equal(now[0],200);
    assert.notEqual(now[1],erin);
    await page.evaluate(()=>(globalThis as any).release());
    await said("The document changed meanwhile.","تغيّر المستند في هذه الأثناء.");
    await page.waitForTimeout(1500);
    assert.equal(logouts,0);
    assert.deepEqual(await here(),now);
    assert.deepEqual([(await kept(page)).length,store.row.rev],[1,rev]);
    // Dave gets it back, and it goes out once.
    await beCalled("dave");
    await button(page,ar?"فتح المستند من جديد":"Open the document again").click();
    await saved(page);
    await cell.filter({hasText:/^5$/}).waitFor();
    await t.waitFor(async()=>assert.deepEqual([(await kept(page)).length,store.row.rev,store.entries.at(-1).subject],[0,rev+1,"dave"]),{timeout:10000});
    assert.equal(server.stored(id).list()[0].attrs["c:40:7"],"5");
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("whoever signs in while the document is being closed is not signed out, in "+lang,{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    const page=await person("dave",lang,"nosos","#live/"+id);
    await saved(page);
    let logouts=0;
    page.on("request",req=>{ if(req.url().endsWith("/v1/live/signout")) logouts++; });
    // The browser takes its time to say that the document is closed.
    await page.evaluate(()=>{
      const request=LockManager.prototype.request as any, state=globalThis as any, gate=new Promise<void>(resolve=>{ state.release=resolve; });
      (LockManager.prototype as any).request=async function(...args:any[]){ if(args[1]?.ifAvailable){ state.closing=true; await gate; } return request.apply(this,args); };
    });
    await button(page,ar?"تسجيل الخروج":"Sign out").click();
    await page.waitForFunction(()=>(globalThis as any).closing);
    await page.context().addCookies([{name:"who",value:"erin",url:server.origin}]);
    await page.evaluate(()=>(globalThis as any).release());
    await page.locator(".live-message").filter({hasText:ar?"تغيّر المستند في هذه الأثناء.":"The document changed meanwhile."}).waitFor();
    await page.waitForTimeout(1500);
    assert.deepEqual([logouts,await page.evaluate(async()=>(await fetch("/v1/live")).status)],[0,200]);
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("a request to sign out ends no other sign-in, whenever it arrives, in "+lang,{timeout:240000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    // Only the session tells them apart. Their providers call both the same.
    server.namesakes("dave","erin");
    const page=await person("dave",lang,"nosos","#live/"+id), out=button(page,ar?"تسجيل الخروج":"Sign out");
    await saved(page);
    const again=button(page,ar?"فتح المستند من جديد":"Open the document again"), retry=button(page,ar?"إعادة محاولة تسجيل الخروج":"Try to sign out again");
    const leave=button(page,ar?"اتركها دون إرسال وسجّل الخروج":"Leave them unsent and sign out"), comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true});
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const changed=()=>said("The document changed meanwhile.","تغيّر المستند في هذه الأثناء."), unsure=()=>said("The server has not confirmed the sign-out.","لم يؤكد الخادم تسجيل الخروج.");
    const here=()=>page.evaluate(async()=>(await fetch("/v1/live")).status);
    const back=async(name:string)=>{ server.signIn(name); await beCalled(name); await again.click(); await saved(page); };
    const lost=(then?:()=>Promise<void>)=>page.route("**/v1/live/signout",async route=>{ await then?.(); await route.abort(); },{times:1});
    let logouts=0;
    page.on("request",req=>{ if(req.url().endsWith("/v1/live/signout")) logouts++; });

    // Erin is here when the request arrives, after the last look.
    server.beforeSignOut(async()=>{ await beCalled("erin"); return "erin"; });
    await out.click();
    await changed();
    assert.deepEqual([logouts,await here()],[1,200]);
    await back("dave");
    assert.equal(await here(),200);

    // Dave himself signed in anew. That is not the sign-in that he wanted to end.
    server.beforeSignOut(async()=>{ server.renew("dave"); return "dave"; });
    await out.click();
    await changed();
    assert.deepEqual([logouts,await here()],[2,200]);
    await back("dave");

    // The first request got lost, and Erin is here before the second. It is not sent, nor is another try.
    await lost(()=>beCalled("erin"));
    await out.click();
    await unsure();
    assert.equal(logouts,3);
    await retry.click();
    await unsure();
    assert.deepEqual([logouts,await here()],[3,200]);
    // For Dave it is, and then it is his own.
    await beCalled("dave");
    await retry.click();
    await said("You are signed out of Maktab in this browser.","سُجّل خروجك من مكتب في هذا المتصفح.");
    assert.deepEqual([logouts,await here()],[4,401]);
    await beCalled("erin");
    assert.equal(await here(),200);

    // Nobody can tell who is here: before the first request none is sent, and after it no second one.
    server.signIn("dave");
    await beCalled("dave");
    await page.goto(server.origin+"/"+lang+"/nosos?again#live/"+id);
    await saved(page);
    await page.route("**/v1/live",route=>route.fulfill({status:503,json:{}}));
    await out.click();
    await said("Could not check who is signed in, so nobody was signed out.","لذا لم يُسجّل خروج أحد.");
    assert.equal(logouts,4);
    await page.unroute("**/v1/live");
    await back("dave");
    await lost(async()=>{ await page.route("**/v1/live",route=>route.fulfill({status:503,json:{}})); });
    await out.click();
    await unsure();
    await page.waitForTimeout(1500);
    assert.equal(logouts,5);
    await page.unroute("**/v1/live");
    await back("dave");

    // An older server cannot end one session alone. Nothing is sent, and the way back is there.
    server.unnamed(true);
    await out.click();
    await said("You are still signed in. Try again later","ما زلت مسجّل الدخول. أعد المحاولة لاحقًا");
    assert.deepEqual([logouts,await here()],[5,200]);
    server.unnamed(false);
    await back("dave");

    // Erin leaves what Dave was writing, and he is back when the request arrives.
    await comment.fill("a draft");
    await beCalled("erin");
    await out.click();
    await leave.waitFor();
    server.beforeSignOut(async()=>{ await beCalled("dave"); return "dave"; });
    await leave.click();
    await changed();
    assert.deepEqual([logouts,await here(),await warns(page)],[6,200,true]);
    await back("dave");
    await comment.waitFor();
    assert.equal(await comment.inputValue(),"a draft");
    await comment.fill("");

    // It ended, and Erin signs in before the answer arrives. Nobody says that she is signed out.
    server.afterSignOut(()=>beCalled("erin"));
    await out.click();
    await said("Somebody has signed in again in this browser since then","سجّل أحدهم الدخول من جديد في هذا المتصفح بعد ذلك");
    assert.deepEqual([logouts,await here()],[7,200]);
    assert.deepEqual((await page.context().cookies(server.origin)).map(({value})=>value),["erin"]);
    assert.ok(await out.isVisible());
    assert.equal(await fields(page).count(),0);
    await beCalled("dave");
    assert.equal(await here(),401);
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("what was typed and not entered stays for its writer when the session ends, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("jadawel",fixture("sales-ar-light.xlsx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), content=page.locator("dialog .live-content");
    await saved(page);
    await allowDownloads(page);
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const card=page.getByRole("region",{name:ar?"عمل لم يُرسل في علامة التبويب هذه":"Unsent work in this tab"}), save=card.getByRole("button",{name:ar?"حفظ نسخة مستقلة":"Save a separate copy"});
    const waits=()=>card.getByText(ar?"لم تُرسل: 1.":"were not sent: 1.").waitFor();
    const close=()=>page.evaluate(()=>{ document.querySelector(".live-content")!.closest("dialog")!.close(); });
    let files=0;
    page.on("download",()=>{ files++; });
    await page.locator('td[data-cell="40,7"]').click();
    await page.keyboard.type("half");
    server.signOut("dave");
    [...server.rooms.get(id).sockets].find((s:any)=>s.who==="dave").ws.close(4003);
    await page.locator(".live-message").filter({hasText:ar?"سُجّل خروجك.":"You are signed out."}).waitFor();
    await waits();
    assert.deepEqual([await warns(page),server.stored(id).list()[0].attrs["c:40:7"]],[true,undefined]);
    assert.ok(!(await card.innerText()).includes("half"));
    // That the field loses the focus changes nothing about it.
    await page.evaluate(()=>{ (document.activeElement as HTMLElement|null)?.blur(); });
    // Nor about what is said: the way back is still there.
    assert.equal(await button(page,ar?"فتح المستند من جديد":"Open the document again").count(),1);
    assert.ok((await page.locator(".live-message").textContent())!.includes(ar?"سُجّل خروجك.":"You are signed out."));
    assert.equal(await warns(page),true);

    // Nobody else sees it or gets it.
    await beCalled("erin");
    await close();
    await page.locator("#liveShare").click();
    await waits();
    assert.equal(await content.isVisible(),false);
    await save.click();
    await card.locator('output[data-state="error"]').filter({hasText:ar?"سجّل الدخول بالحساب الذي كتب هذا":"Sign in with the account that wrote this"}).waitFor();
    assert.deepEqual([files,await warns(page)],[0,true]);

    // The last yes before the file is for Dave, who closes the panel. Erin has it open when it arrives,
    // with a document of her own in it, so that nothing else is asked then.
    await button(page,ar?"فتح المستند من جديد":"Open the document again").click();
    await saved(page);
    await waits();
    server.signIn("dave");
    await beCalled("dave");
    let seen=0, go=()=>{}, arrived=()=>{};
    const gate=new Promise<void>(resolve=>{ go=resolve; }), held=new Promise<void>(resolve=>{ arrived=resolve; }), room="**/v1/live/"+id+"/room";
    await page.route(room,async route=>{
      const response=await route.fetch();
      if(++seen===2) { arrived(); await gate; }
      await route.fulfill({response});
    });
    await save.click();
    await held;
    await close();
    await beCalled("erin");
    await page.locator("#liveShare").click();
    await waits();
    go();
    await page.waitForTimeout(700);
    await page.unroute(room);
    assert.deepEqual([files,await warns(page)],[0,true]);
    await waits();

    // Dave gets it, and then nothing waits any more.
    await beCalled("dave");
    const [copy]=await Promise.all([page.waitForEvent("download"),save.click()]);
    assert.deepEqual(JSON.parse(readFileSync(await copy.path(),"utf8")).pending.map(({kind,text}:any)=>[kind,text]),[["entry","half"]]);
    await card.getByRole("button",{name:ar?"لديّ النسخة":"I have the copy"}).click();
    await card.waitFor({state:"detached"});
    assert.equal(await warns(page),false);
    await well(alice,page);
  });

  await t.test("comments are sent, saved or discarded before signing out, and suggestions stay whole",{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    server.grant(id,"dave","commenter");
    const dave=await person("dave","en","nosos","#live/"+id), out=button(dave,"Sign out"), message=dave.locator(".live-message");
    await same(server,id,[alice,dave]);
    await allowDownloads(dave);
    const comment=dave.getByPlaceholder("Comment on the selection"), card=dave.getByRole("region",{name:"Unsent edits found"});
    const waiting=dave.getByRole("region",{name:"Unsent work in this tab"}), suggestion=dave.getByLabel("Suggested text");
    const select=(nth:number,end:number)=>fields(dave).nth(nth).evaluate((area:HTMLTextAreaElement,end)=>{ area.focus(); area.setSelectionRange(0,end); area.dispatchEvent(new Event("select")); },end);
    const queue=async(text:string)=>{
      server.offline("dave");
      await dave.locator('output[data-state="offline"]').waitFor();
      await select(1,4);
      await comment.fill(text);
      await button(dave,"Comment").click();
      await dave.waitForFunction(()=>!(document.querySelector('[placeholder="Comment on the selection"]') as HTMLInputElement).value);
    };

    await noRetry(dave);
    await queue("queued words");
    assert.equal(await warns(dave),true);
    await out.click();
    await message.filter({hasText:"not fully saved yet"}).waitFor();
    // Who is here can be asked again, and the document has not come back yet.
    server.online("dave");
    await button(dave,"Save a copy or discard them").click();
    await card.getByText("These edits are only in this tab.").waitFor();
    assert.equal(await warns(dave),true);
    const [download]=await Promise.all([dave.waitForEvent("download"),card.getByRole("button",{name:"Save a separate copy"}).click()]);
    assert.ok(readFileSync(await download.path(),"utf8").includes("queued words"));
    await dave.evaluate(()=>(globalThis as any).retry());
    await card.getByRole("button",{name:"I have the copy"}).click();
    await saved(dave);
    assert.equal(await warns(dave),false);

    // What the page kept after a sign-out can be saved by its writer, with all that belongs to it, or discarded.
    const lose=async()=>{
      server.signOut("dave");
      server.online("dave");
      await dave.evaluate(()=>window.dispatchEvent(new Event("online")));
      await waiting.getByText("were not sent: 1.").waitFor();
      server.signIn("dave");
    };
    await queue("waiting words");
    await lose();
    const [copy]=await Promise.all([dave.waitForEvent("download"),waiting.getByRole("button",{name:"Save a separate copy"}).click()]);
    const {pending}=JSON.parse(readFileSync(await copy.path(),"utf8"));
    assert.equal(pending.length,1);
    assert.deepEqual([pending[0].kind,pending[0].text,pending[0].anchor.end],["comment","waiting words",4]);
    assert.equal(await warns(dave),true,"an offered file may not be there");
    await waiting.getByRole("button",{name:"I have the copy"}).click();
    await waiting.waitFor({state:"detached"});
    await button(dave,"Open the document again").click();
    await saved(dave);
    await queue("unwanted words");
    await lose();
    await waiting.getByRole("button",{name:"Discard"}).click();
    await dave.getByRole("dialog",{name:"Discard these edits?"}).getByRole("button",{name:"Discard",exact:true}).click();
    await waiting.waitFor({state:"detached"});
    assert.equal(await warns(dave),false);
    await button(dave,"Open the document again").click();
    await saved(dave);
    assert.equal(server.stored(id).threads().length,0);

    // A suggestion stays with its words when they are no longer selected, and goes with the comment.
    await select(1,4);
    await dave.getByLabel("Suggest other words").check();
    await suggestion.fill("other words");
    await select(1,0);
    assert.ok(await suggestion.isVisible());
    await out.click();
    await message.filter({hasText:"Send or clear the comment"}).waitFor();
    assert.ok(await suggestion.evaluate(el=>el===document.activeElement));
    await comment.fill("with a reason");
    await button(dave,"Comment").click();
    await alice.locator("article").getByText("Suggested: other words").waitFor();
    await suggestion.waitFor({state:"hidden"});
    const [thread]=server.stored(id).threads();
    assert.deepEqual([thread.text,thread.suggestion,thread.anchor.start,thread.anchor.end],["with a reason","other words",0,4]);

    // The words changed meanwhile: it is not sent about others, and nothing of it is lost.
    await select(0,4);
    await dave.getByLabel("Suggest other words").check();
    await suggestion.fill("more words");
    await select(0,0);
    await fields(alice).first().fill("Alice changed this");
    await same(server,id,[alice,dave]);
    await comment.fill("still about it");
    await button(dave,"Comment").click();
    await message.filter({hasText:"Select the words that your suggestion replaces"}).waitFor();
    assert.deepEqual([await comment.inputValue(),await suggestion.inputValue()],["still about it","more words"]);
    assert.equal(server.stored(id).threads().length,1);
    await comment.fill("");
    await out.click();
    await message.filter({hasText:"Send or clear the comment"}).waitFor();
    await button(dave,"Discard this text").click();
    await suggestion.waitFor({state:"hidden"});
    assert.ok(await out.evaluate(el=>el===document.activeElement));
    await out.click();
    await message.filter({hasText:"You are signed out of Maktab"}).waitFor();
    await well(alice,dave);
  });

  for(const lang of ["en","ar"]) await t.test("an account that has signed out is not named by an older answer, in "+lang,{timeout:60000},async t=>{
    const {server,person,well}=await setup(t,browser), ar=lang==="ar";
    const page=await person("alice",lang), out=button(page,ar?"تسجيل الخروج":"Sign out"), line=page.locator(".live-message");
    await page.locator("#liveShare").click();
    await out.waitFor();
    await page.route("**/v1/live",route=>route.request().method()==="POST"?route.fulfill({status:403,json:{error:"denied"}}):route.fallback());
    await page.evaluate(()=>{
      const real=globalThis.fetch, state=globalThis as any;
      globalThis.fetch=async(...request)=>{
        if(String(request[0])!=="/v1/live" || (request[1]?.method??"GET")!=="GET") return real(...request);
        globalThis.fetch=real;
        const answer=await real(...request);
        await new Promise<void>(go=>{ state.answer=go; });
        return answer;
      };
    });
    await button(page,ar?"بدء مستند فارغ":"Start an empty one").click();
    await line.filter({hasText:ar?"لا تملك صلاحية الوصول إلى هذا المستند.":"You have no access to this document."}).waitFor();
    await answerHeld(page);
    await out.click();
    await line.filter({hasText:ar?"سُجّل خروجك من مكتب في هذا المتصفح.":"You are signed out of Maktab in this browser."}).waitFor();
    const said=await line.textContent();
    await giveAnswer(page);
    await page.evaluate(()=>new Promise(done=>setTimeout(done,100)));
    assert.deepEqual([await line.textContent(),await line.locator("code").count(),await out.count()],[said,0,0]);
    await page.locator('dialog a[href="/v1/live/login"]').waitFor();
    assert.equal(server.rooms.size,0);
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("a refusal and the account that it names are not for whoever comes next, in "+lang,{timeout:120000},async t=>{
    const {server,person,well}=await setup(t,browser), ar=lang==="ar";
    const page=await person("alice",lang), line=page.locator(".live-message"), named=line.locator("code");
    const refusal=ar?"لا تملك صلاحية الوصول إلى هذا المستند.":"You have no access to this document.";
    const become=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const focus=()=>page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    const shut=async()=>{ await page.keyboard.press("Escape"); await page.locator("dialog.live-panel").waitFor({state:"hidden"}); };
    const reopen=async()=>{
      await page.locator("#liveShare").click();
      await page.getByRole("checkbox",{name:ar?/الملف الأصلي/:/original file/i}).waitFor();
    };
    const gone=()=>page.waitForFunction(words=>!document.querySelector(".live-message")!.textContent!.includes(words),refusal);
    /** From now on the page notes each account that the line names, however short. */
    const note=()=>page.evaluate(()=>{
      const all:string[]=(globalThis as any).names=[], line=document.querySelector(".live-message")!;
      new MutationObserver(()=>{ const code=line.querySelector("code"); if(code) all.push(code.textContent!); }).observe(line,{childList:true,subtree:true,characterData:true});
    });
    const names=()=>page.evaluate(()=>(globalThis as any).names);
    await page.route("**/v1/live",route=>route.request().method()==="POST"?route.fulfill({status:403,json:{error:"denied"}}):route.fallback());
    /** Alice is refused. With `held` the answer that says who she is waits. */
    const refused=async(held:boolean)=>{
      await become("alice");
      await page.goto(server.origin+"/"+lang+"/nosos?again="+Math.random());
      await reopen();
      if(held) await page.evaluate(()=>{
        const real=globalThis.fetch, state=globalThis as any;
        state.answer=null;
        globalThis.fetch=async(...request)=>{
          if(String(request[0])!=="/v1/live" || (request[1]?.method??"GET")!=="GET") return real(...request);
          globalThis.fetch=real;
          const answer=await real(...request);
          await new Promise<void>(go=>{ state.answer=go; });
          return answer;
        };
      });
      await button(page,ar?"بدء مستند فارغ":"Start an empty one").click();
      await line.filter({hasText:refusal}).waitFor();
      if(held) await answerHeld(page);
      else {
        await named.waitFor();
        assert.equal(await named.textContent(),"alice");
      }
    };

    // Her name is still on its way when the panel is closed, and Carol opens it. Or Carol comes back to the window.
    for(const how of ["panel","window"]) {
      await refused(true);
      await note();
      if(how==="panel") {
        await shut();
        await become("carol");
        await reopen();
      } else {
        await become("carol");
        await focus();
      }
      await giveAnswer(page);
      await gone();
      assert.deepEqual([await named.count(),await names()],[0,[]],how);
    }

    // It is there already. Carol does not find it, nor what was refused to somebody else.
    for(const how of ["panel","window"]) {
      await refused(false);
      if(how==="panel") {
        await shut();
        await named.waitFor({state:"detached"});
        await become("carol");
        await note();
        await reopen();
      } else {
        await become("carol");
        // The name goes before anybody has answered.
        await focus();
        await note();
      }
      await gone();
      assert.deepEqual([await named.count(),await names()],[0,[]],how);
    }

    // Somebody of another provider who has the same subject is not her either.
    for(const how of ["panel","window"]) {
      await refused(false);
      if(how==="panel") await shut();
      server.renew("alice");
      if(how==="panel") await reopen(); else await focus();
      await gone();
      assert.equal(await named.count(),0,how);
    }

    // For Alice herself it stays, also if its first answer comes after she has opened the panel again.
    for(const held of [true,false]) {
      await refused(held);
      await shut();
      await reopen();
      if(held) await giveAnswer(page);
      await named.waitFor();
      assert.equal(await named.textContent(),"alice");
      await line.filter({hasText:refusal}).waitFor();
      await focus();
      await named.waitFor();
      assert.equal(await named.textContent(),"alice");
    }
    assert.equal(server.rooms.size,0);
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("a refusal that comes late is about whoever asked, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:owner,id}=await share("nosos",fixture("Loom Yard.docx")), room="**/v1/live/"+id+"/room";
    server.grant(id,"carol","editor");
    // Erin has the same subject with another provider.
    server.namesakes("dave","erin");
    const refusal=ar?"لا تملك صلاحية الوصول إلى هذا المستند.":"You have no access to this document.";
    for(const how of ["window","panel"]) for(const next of ["carol","dave","erin"]) {
      const page=await person("",lang), line=page.locator(".live-message"), named=line.locator("code"), again=button(page,ar?"إعادة المحاولة":"Try again");
      const become=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
      await become("dave");
      // The answer to Dave is there, and the page does not have it yet.
      const answered=Promise.withResolvers<void>(), go=Promise.withResolvers<void>();
      await page.route(room,async route=>{ const response=await route.fetch(); answered.resolve(); await go.promise; await route.fulfill({response}); });
      await anew(page,server.origin+"/"+lang+"/nosos#live/"+id);
      await answered.promise;
      await page.evaluate(words=>{
        const state=globalThis as any, line=document.querySelector(".live-message")!;
        state.told=0;
        new MutationObserver(()=>{ if(line.textContent!.includes(words)) state.told++; }).observe(line,{childList:true,subtree:true,characterData:true});
      },refusal);
      if(how==="panel") await page.evaluate(()=>{ document.querySelector(".live-content")!.closest("dialog")!.close(); });
      await become(next);
      // Nobody has answered yet who is here now when the refusal arrives.
      await holdAnswer(page,"/v1/live");
      if(how==="panel") await page.locator("#liveShare").click(); else await page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
      go.resolve();
      await answerHeld(page);
      // The panel asks on its own when it is opened again, and then only that answer waits.
      if(how==="window" || next!=="dave") assert.equal(await page.evaluate(()=>(globalThis as any).told),0);
      await giveAnswer(page);
      if(next==="dave") {
        await line.filter({hasText:refusal}).waitFor();
        await named.waitFor();
        assert.equal(await named.textContent(),"dave");
      } else {
        await page.waitForTimeout(300);
        assert.deepEqual([await page.evaluate(()=>(globalThis as any).told),await named.count()],[0,0]);
        // Carol may open it.
        if(how==="window" && next==="carol") {
          await page.unroute(room);
          await again.click();
          await saved(page);
        }
      }
      await page.context().close();
    }
    await well(owner);
  });

  for(const lang of ["en","ar"]) for(const app of ["jadawel","nosos"]) await t.test("the focus covers what was typed before anybody has answered, also if nobody was refused before: "+app+", in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar", sheet=app==="jadawel";
    const {page:alice,id}=await share(app,fixture(sheet?"sales-ar-light.xlsx":"Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,sheet?"editor":"commenter");
    const page=await person("dave",lang,app,"#live/"+id);
    await saved(page);
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true}), value=page.locator('.live-tools input[maxlength="10666"]');
    const show=button(page,ar?"إظهار ما كان يُكتب":"Show what was being written"), line=page.locator(".live-message");
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    /** What can be seen in the very moment that the window has the focus: the document and the comment. */
    const focus=()=>comment.evaluate(field=>{
      window.dispatchEvent(new Event("focus"));
      return [(document.querySelector(".live-content") as HTMLElement).hidden,!!field.getClientRects().length,(document.querySelector(".live-curtain") as HTMLElement).hidden];
    });
    await comment.fill("canary comment");
    if(sheet) {
      await page.locator('td[data-cell="40,7"]').click();
      await page.keyboard.press("5");
    }
    assert.equal(await line.textContent(),"");

    await beCalled("erin");
    await holdAnswer(page,"/room");
    assert.deepEqual(await focus(),[sheet,false,false]);
    await answerHeld(page);
    await show.waitFor();
    await giveAnswer(page);
    await show.click();
    await line.filter({hasText:ar?"سجّل الدخول بالحساب الذي كتب هذا":"Sign in with the account that wrote this"}).waitFor();
    await comment.waitFor({state:"hidden"});
    if(sheet) await value.waitFor({state:"hidden"});
    assert.deepEqual([await comment.inputValue(),await warns(page)],["canary comment",true]);

    // Its writer is back, and finds all of it.
    await beCalled("dave");
    assert.deepEqual(await focus(),[sheet,false,false]);
    await show.waitFor({state:"hidden"});
    await comment.waitFor();
    assert.equal(await comment.inputValue(),"canary comment");
    if(sheet) {
      await t.waitFor(async()=>assert.ok(await value.evaluate(el=>el===document.activeElement)));
      assert.equal(await value.inputValue(),"5");
      assert.equal(server.stored(id).list()[0].attrs["c:40:7"],undefined);
      await page.keyboard.press("Enter");
      await t.waitFor(()=>assert.equal(server.stored(id).list()[0].attrs["c:40:7"],"5"));
    }
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) for(const leaf of ["room","recovery/key"]) await t.test("an opening that was overtaken changes nothing any more: "+leaf+", in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("jadawel",fixture("sales-ar-light.xlsx"));
    server.grant(id,"dave","editor");
    const page=await person("dave",lang,"jadawel"), retry=button(page,ar?"إعادة المحاولة":"Try again"), value=page.locator('.live-tools input[maxlength="10666"]');
    const here=()=>[...server.rooms.get(id).sockets].filter((s:any)=>s.who==="dave");
    // Playwright stops to hold requests when its last route is used up, and lets go of those that are still held.
    // This one stays, so that an answer waits for the test also after another one has arrived.
    await page.route("**/v1/live/"+id+"/"+leaf,route=>route.fallback());
    /** The next answer is there, and arrives when the test says so. */
    const hold=async()=>{
      const there=Promise.withResolvers<void>(), gate=Promise.withResolvers<void>(), through=Promise.withResolvers<void>();
      await page.route("**/v1/live/"+id+"/"+leaf,async route=>{
        const response=await route.fetch();
        there.resolve();
        await gate.promise;
        await route.fulfill({response});
        arrived=true;
        through.resolve();
      },{times:1});
      let arrived=false;
      return {there:there.promise,arrived:()=>arrived,give:async()=>{ gate.resolve(); await through.promise; }};
    };
    const url=server.origin+"/"+lang+"/jadawel#live/"+id;

    let old=await hold();
    await anew(page,url);
    await old.there;
    await retry.click();
    await saved(page);
    await page.locator('td[data-cell="40,7"]').click();
    await page.keyboard.press("5");
    const [socket]=here(), field=await value.elementHandle();
    await old.give();
    await page.waitForTimeout(500);
    assert.ok(await field!.evaluate(el=>el.isConnected && el===document.activeElement));
    assert.deepEqual([await value.inputValue(),await page.locator(".live-message").textContent(),here().length],["5","",1]);
    assert.equal(here()[0],socket);
    await page.keyboard.press("Enter");
    await t.waitFor(()=>assert.equal(server.stored(id).list()[0].attrs["c:40:7"],"5"));
    await saved(page);

    // The older one waits for the newer one, also if it is there first.
    old=await hold();
    await anew(page,url);
    await old.there;
    // The page from before is gone.
    await t.waitFor(()=>assert.equal(here().length,0));
    const next=await hold();
    await retry.click();
    await next.there;
    await old.give();
    await page.waitForTimeout(500);
    // One by one, so that a failure says which: the older answer has arrived and the newer one has not, no
    // connection was made, no document is there, and the page can still be asked to try again.
    assert.equal(old.arrived(),true);
    assert.equal(next.arrived(),false);
    assert.equal(here().length,0);
    assert.equal(await page.locator(".live-tools").count(),0);
    assert.equal(await retry.count(),1);
    await next.give();
    await saved(page);
    await t.waitFor(()=>assert.equal(here().length,1));

    // If the newer one comes to nothing, the older one still opens the document.
    old=await hold();
    await anew(page,url);
    await old.there;
    await page.route("**/v1/live/"+id+"/"+leaf,route=>route.fulfill({status:503,json:{}}),{times:1});
    await retry.click();
    await page.waitForFunction(()=>document.querySelector(".live-message")?.textContent);
    await old.give();
    await saved(page);
    await page.locator('td[data-cell="40,7"]').filter({hasText:/^5$/}).waitFor();
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("work that waits in the tab stays if nobody can say whose it is once the copy is there, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"commenter");
    const page=await person("dave",lang,"nosos","#live/"+id);
    await same(server,id,[alice,page]);
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true});
    const card=page.getByRole("region",{name:ar?"عمل لم يُرسل في علامة التبويب هذه":"Unsent work in this tab"}), save=card.getByRole("button",{name:ar?"حفظ نسخة مستقلة":"Save a separate copy"});
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    await page.evaluate(()=>{
      const state=globalThis as any;
      Object.assign(state,{at:"",text:"",go:null});
      const stop=(step:string)=>state.at===step?new Promise<void>(go=>{ state.go=go; }):undefined;
      state.showSaveFilePicker=async()=>{
        let bytes=new Uint8Array();
        return {createWritable:async()=>({write:async(data:Uint8Array)=>{ bytes=data.slice(); },
          close:async()=>{ state.text=new TextDecoder().decode(bytes); await stop("close"); },abort:async()=>{}}),
          getFile:async()=>({arrayBuffer:async()=>{ await stop("read"); return bytes.buffer; }})};
      };
    });
    await noRetry(page);
    server.offline("dave");
    await page.locator('output[data-state="offline"]').waitFor();
    await fields(page).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });
    await comment.fill("canary of dave");
    await button(page,ar?"تعليق":"Comment").click();
    await t.waitFor(async()=>assert.equal(await comment.inputValue(),""));
    server.signOut("dave");
    server.online("dave");
    await page.evaluate(()=>window.dispatchEvent(new Event("online")));
    await card.getByText(ar?"لم تُرسل: 1.":"were not sent: 1.").waitFor();
    server.signIn("dave");

    for(const step of ["close","read"]) for(const how of ["reopened","another"]) {
      await page.evaluate(step=>{ Object.assign(globalThis as any,{at:step,go:null,text:""}); },step);
      await save.click();
      await page.waitForFunction(()=>(globalThis as any).go);
      if(how==="reopened") {
        await page.evaluate(()=>{ document.querySelector(".live-content")!.closest("dialog")!.close(); });
        await page.locator("#liveShare").click();
      } else await beCalled("erin");
      await page.evaluate(()=>{ const state=globalThis as any; state.at=""; state.go(); });
      await card.locator('output[data-state="error"]').waitFor();
      await card.getByText(ar?"لم تُرسل: 1.":"were not sent: 1.").waitFor();
      assert.deepEqual([await warns(page),await page.evaluate(()=>(globalThis as any).text.includes("canary of dave"))],[true,true],step+", "+how);
      await concealed(page);
      await beCalled("dave");
    }
    // Its writer saves it, and then it is not needed here any more.
    await save.click();
    await card.waitFor({state:"detached"});
    assert.deepEqual([await warns(page),server.stored(id).threads().length],[false,0]);
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("consent to send the original file ends with the sign-in that gave it, in "+lang,{timeout:90000},async t=>{
    const {server,person,well}=await setup(t,browser), ar=lang==="ar", uploads:string[]=[];
    // Two providers call them the same, so the subject does not tell them apart.
    server.namesakes("alice","erin");
    const page=await person("alice",lang), file=fixture("Loom Yard.docx");
    page.on("request",req=>{ if(req.url()===server.origin+"/v1/live" && req.method()==="POST") uploads.push(req.headers()["content-type"]); });
    const original=page.getByRole("checkbox",{name:ar?/مشاركة الملف الأصلي/:/original file/i}), input=page.locator('dialog input[type="file"]');
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const focus=()=>page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    const withdrawn=()=>t.waitFor(async()=>assert.equal(await original.isChecked(),false));
    const line=page.locator(".live-message");
    await page.locator("#liveShare").click();
    await original.check();

    await beCalled("erin");
    await focus();
    await withdrawn();
    // The browser changes hands, and the window has not noticed.
    await original.check();
    await beCalled("alice");
    await input.setInputFiles(file);
    await line.filter({hasText:ar?"لم يُرفع أي شيء.":"Nothing was uploaded."}).waitFor();
    await withdrawn();
    // The same account has signed in again elsewhere.
    await original.check();
    server.renew("alice");
    await focus();
    await withdrawn();
    // While the last check before the upload is on its way.
    await original.check();
    await line.evaluate(el=>{ el.replaceChildren(); });
    await holdAnswer(page,"/v1/live");
    await input.setInputFiles(file);
    await answerHeld(page);
    await beCalled("erin");
    await focus();
    await withdrawn();
    await giveAnswer(page);
    await line.filter({hasText:ar?"لم يُرفع أي شيء.":"Nothing was uploaded."}).waitFor();
    assert.deepEqual([uploads,server.rooms.size],[[],0]);

    // Whoever is here can still say yes.
    await original.check();
    server.namesakes();
    await beCalled("alice");
    await focus();
    await withdrawn();
    await original.check();
    await input.setInputFiles(file);
    await saved(page);
    assert.deepEqual(uploads,["application/octet-stream"]);
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("an original file is only for the sign-in that the offer was made to, in "+lang,{timeout:90000},async t=>{
    const {server,person,well}=await setup(t,browser), ar=lang==="ar", uploads:string[]=[];
    server.namesakes("alice","erin");
    const page=await person("alice",lang), file=fixture("Loom Yard.docx");
    page.on("request",req=>{ if(req.url()===server.origin+"/v1/live" && req.method()==="POST") uploads.push(req.headers()["content-type"]); });
    const original=page.getByRole("checkbox",{name:ar?/مشاركة الملف الأصلي/:/original file/i}), input=page.locator('dialog input[type="file"]');
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const line=page.locator(".live-message"), refused=line.filter({hasText:ar?"لم يُرفع أي شيء.":"Nothing was uploaded."});

    // The offer is still on its way when the browser changes hands, and the window never gets the focus.
    await holdAnswer(page,"/v1/live");
    await page.locator("#liveShare").click();
    await answerHeld(page);
    await beCalled("erin");
    await giveAnswer(page);
    await original.check();
    await input.setInputFiles(file);
    await refused.waitFor();
    await t.waitFor(async()=>assert.equal(await original.isChecked(),false));
    assert.deepEqual([uploads,server.rooms.size],[[],0]);

    // It changes hands after the last answer, and right before the server takes the file.
    await original.check();
    await line.evaluate(el=>{ el.replaceChildren(); });
    server.beforeCreate(async()=>"alice");
    await input.setInputFiles(file);
    await refused.waitFor();
    await t.waitFor(async()=>assert.equal(await original.isChecked(),false));
    assert.deepEqual([uploads,server.rooms.size],[["application/octet-stream"],0]);

    // A server that has no name for a sign-in is offered what can be seen, and nothing else.
    server.unnamed(true);
    server.namesakes();
    await page.reload();
    await page.locator("#liveShare").click();
    await page.getByText(ar?/يُرفع المحتوى المرئي فقط\.$/:/Only visible content is uploaded\.$/).waitFor();
    assert.equal(await original.count(),0);
    await input.setInputFiles(file);
    await saved(page);
    assert.deepEqual(uploads,["application/octet-stream","application/json"]);
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("the focus covers a recovery copy before anybody has answered, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    for(const name of ["bob","erin"]) server.grant(id,name,"editor");
    const page=await person("bob",lang,"nosos","#live/"+id), canary="canary of bob";
    await same(server,id,[alice,page]);
    const card=page.getByRole("region",{name:ar?"عُثر على تعديلات لم تُرسل":"Unsent edits found"}), words=card.getByText(canary);
    const open=card.getByRole("button",{name:ar?"فتح نسخة الاسترداد":"Open recovery copy"}), save=card.getByRole("button",{name:ar?"حفظ نسخة مستقلة":"Save a separate copy"});
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    /** What can be seen in the very moment that the window has the focus: the words on the card, the document and what is beside it. */
    const focus=()=>card.evaluate(region=>{
      window.dispatchEvent(new Event("focus"));
      return [region.textContent!.includes("canary"),...[".live-content",".live-panel > aside"].map(part=>!!document.querySelector(part)!.getClientRects().length)];
    });
    const unseen=[false,false,false];
    const covered=async()=>{
      await concealed(page);
      assert.deepEqual([await fields(page).count(),await save.count(),await warns(page)],[0,0,true]);
    };
    await page.evaluate(()=>{ WebSocket.prototype.send=()=>{}; });
    await fields(page).first().fill(canary);
    await page.locator('output[data-state="local"]').waitFor();
    [...server.rooms.get(id).sockets].find((s:any)=>s.who==="bob").ws.close(4002);
    await words.waitFor();
    await save.waitFor();

    // Its writer is still here. All of it comes back, and so does the focus.
    await fields(page).first().focus();
    await holdAnswer(page,"/room");
    assert.deepEqual(await focus(),unseen);
    await answerHeld(page);
    assert.equal(await words.count(),0);
    assert.equal(await fields(page).first().isVisible(),false);
    await giveAnswer(page);
    await words.waitFor();
    await fields(page).first().waitFor();
    assert.equal((await texts(page))[0],canary);
    assert.ok(await fields(page).first().evaluate(field=>field===document.activeElement));

    // Somebody else is. Nothing was there for them, neither before the answer nor after it.
    await holdAnswer(page,"/room");
    await beCalled("erin");
    assert.deepEqual(await focus(),unseen);
    await answerHeld(page);
    await giveAnswer(page);
    await card.locator('output[data-state="error"]').filter({hasText:ar?"سجّل الدخول بالحساب الذي كتب هذا":"Sign in with the account that wrote this"}).waitFor();
    await covered();
    await beCalled("bob");
    await focus();
    await words.waitFor();
    await open.click();
    await save.waitFor();

    // Without a network nobody can tell.
    server.offline("bob");
    assert.deepEqual(await focus(),unseen);
    await card.locator('output[data-state="error"]').filter({hasText:ar?"تعذّر التحقق من الحساب المسجّل دخوله":"Could not check who is signed in"}).waitFor();
    await covered();
    server.online("bob");
    await focus();
    await words.waitFor();
    await open.click();
    await save.waitFor();
    assert.equal((await texts(page))[0],canary);
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("a refusal is hidden until the one who was refused is known to be here, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:owner,id}=await share("nosos",fixture("Loom Yard.docx"));
    const refusal=ar?"لا تملك صلاحية الوصول إلى هذا المستند.":"You have no access to this document.";
    for(const how of ["window","panel"]) {
      const page=await person("dave",lang,"nosos","#live/"+id), line=page.locator(".live-message"), named=line.locator("code");
      const seen=async()=>[(await line.textContent())!.includes(refusal),await named.count()];
      const back=()=>how==="panel"?page.locator("#liveShare").click():page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
      /** Done when the page has heard that the panel is closed, which it is told later: this listener is the last one. */
      const leave=async()=>{ if(how==="panel") await page.evaluate(()=>new Promise<void>(done=>{
        const panel=document.querySelector(".live-content")!.closest("dialog")!;
        panel.addEventListener("close",()=>done(),{once:true});
        panel.close();
      })); };
      /** Every question about who is here waits for the test, and fails then if it says so. */
      const hold=async(fails=false)=>{
        const asked=Promise.withResolvers<void>(), gate=Promise.withResolvers<void>();
        const turn=async(route:Route)=>{ asked.resolve(); await gate.promise; await (fails?route.fulfill({status:503,json:{error:"unavailable"}}):route.fallback()); };
        await page.route("**/v1/live",turn);
        return {asked:asked.promise,now:()=>gate.resolve(),end:()=>page.unroute("**/v1/live",turn)};
      };
      const his=async()=>{
        await line.filter({hasText:refusal}).waitFor();
        await named.waitFor();
        assert.equal(await named.textContent(),"dave",how);
      };
      await his();

      // Dave is still here, but nobody knows that yet. Then he has it back.
      await leave();
      if(how==="panel") assert.deepEqual(await seen(),[false,0]);
      const slow=await hold();
      await back();
      await slow.asked;
      assert.deepEqual(await seen(),[false,0],how);
      slow.now();
      await his();
      await slow.end();

      // Nobody can tell. That proves nothing, and the next time does.
      await leave();
      const failed=await hold(true);
      await back();
      await failed.asked;
      failed.now();
      await page.waitForTimeout(300);
      assert.deepEqual(await seen(),[false,0],how);
      await failed.end();
      await leave();
      await back();
      await his();

      // Erin has the same subject with another provider, and is not him.
      server.namesakes("dave","erin");
      await leave();
      await page.context().addCookies([{name:"who",value:"erin",url:server.origin}]);
      await page.evaluate(words=>{
        const state=globalThis as any, line=document.querySelector(".live-message")!;
        state.told=0;
        new MutationObserver(()=>{ if(line.textContent!.includes(words) || line.querySelector("code")) state.told++; }).observe(line,{childList:true,subtree:true,characterData:true});
      },refusal);
      const other=await hold();
      await back();
      await other.asked;
      assert.deepEqual(await seen(),[false,0],how);
      other.now();
      await page.waitForTimeout(300);
      assert.deepEqual([await seen(),await page.evaluate(()=>(globalThis as any).told)],[[false,0],0],how);
      server.namesakes();
      await page.context().close();
    }
    await well(owner);
  });

  for(const lang of ["en","ar"]) for(const how of ["unknown","unknown, opened again","another","unnamed"]) await t.test("a refusal is never given to an account that only answered after it: "+how+", in "+lang,{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:owner,id}=await share("nosos",fixture("Loom Yard.docx")), room="**/v1/live/"+id+"/room";
    const refusal=ar?"لا تملك صلاحية الوصول إلى هذا المستند.":"You have no access to this document.";
    const page=await person("",lang), line=page.locator(".live-message"), named=line.locator("code");
    const become=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const gone=()=>page.waitForFunction(words=>!document.querySelector(".live-message")!.textContent!.includes(words),refusal);
    const unknown=how.startsWith("unknown"), changed=ar?"تغيّر المستند في هذه الأثناء.":"The document changed meanwhile.";
    await become("dave");
    // A server from before sign-ins had names cannot tell two of one subject apart.
    if(how==="unnamed") server.unnamed(true);
    const answered=Promise.withResolvers<void>(), go=Promise.withResolvers<void>();
    await page.route(room,async route=>{ const response=await route.fetch(); answered.resolve(); await go.promise; await route.fulfill({response}); });
    // Nobody could tell who was here when this was tried.
    const failed=Promise.withResolvers<void>();
    if(unknown) await page.route("**/v1/live",async route=>{ await route.fulfill({status:503,json:{error:"unavailable"}}); failed.resolve(); });
    await anew(page,server.origin+"/"+lang+"/nosos#live/"+id);
    await answered.promise;
    if(unknown) {
      await failed.promise;
      await page.unroute("**/v1/live");
    }
    // The browser changes hands in another window, and this one does not get the focus.
    if(how!=="unnamed") await become("carol");
    await holdAnswer(page,"/v1/live");
    go.resolve();
    await answerHeld(page);
    assert.equal(await named.count(),0);
    await giveAnswer(page);
    if(how==="another") await gone();
    else {
      await page.waitForTimeout(300);
      assert.ok((await line.textContent())!.includes(refusal));
      assert.equal(await named.count(),0);
      // From here on somebody else may look at it. The page notes what the line says, however short: neither the
      // refusal nor a name, and not that the document changed, which it did not.
      await page.evaluate(async([again,...words])=>{
        const all:string[]=(globalThis as any).said=[], line=document.querySelector(".live-message")!, panel=line.closest("dialog")!;
        const note=()=>{ if(line.querySelector("code") || words.some(text=>line.textContent!.includes(text))) all.push(line.textContent!); };
        if(again) await new Promise<void>(done=>{ panel.addEventListener("close",()=>done(),{once:true}); panel.close(); });
        else window.dispatchEvent(new Event("focus"));
        note();
        new MutationObserver(note).observe(line,{childList:true,subtree:true,characterData:true});
      },[how.endsWith("again")?"again":"",refusal,changed]);
      if(how.endsWith("again")) await page.locator("#liveShare").click();
      // While it is being asked who is here the line keeps an empty place for the words. It goes with the answer.
      await page.waitForFunction(()=>!document.querySelector(".live-message")!.childNodes.length);
      await page.waitForTimeout(300);
      assert.deepEqual(await page.evaluate(()=>(globalThis as any).said),[]);
    }
    const text=(await line.textContent())!;
    assert.deepEqual([text.includes(refusal),text.includes(changed),await named.count()],[false,false,0]);
    await well(owner,page);
  });

  for(const lang of ["en","ar"]) for(const how of ["focus","opened again"]) await t.test("a passcode that is refused late says nothing to whoever is there by then: "+how+", in "+lang,{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice}=await share("nosos",fixture("Loom Yard.docx"));
    await tab(alice,"Invite").click();
    await alice.getByPlaceholder("Passcode (optional)").fill("sesame");
    await button(alice,"Create view link").click();
    await alice.getByRole("tabpanel").getByText("View link created",{exact:true}).waitFor();
    const secret=new URL(await alice.locator('dialog input[type="url"]').inputValue()).pathname.slice(3);
    const refusal=ar?"لا تملك صلاحية الوصول إلى هذا المستند.":"You have no access to this document.", changed=ar?"تغيّر المستند في هذه الأثناء.":"The document changed meanwhile.";
    const guest=await person("dave",lang,"nosos","#s/"+secret), line=guest.locator(".live-message");
    const pass=guest.locator('dialog input[type="password"]'), enter=button(guest,ar?"فتح المستند المشترك":"Open the shared document");
    // Whoever waits for it is told.
    await pass.fill("wrong");
    await enter.click();
    await line.filter({hasText:refusal}).waitFor();

    await holdAnswer(guest,"/s/"+secret);
    await enter.click();
    await answerHeld(guest);
    await guest.context().addCookies([{name:"who",value:"erin",url:server.origin}]);
    await guest.evaluate(async([again,...words])=>{
      const all:string[]=(globalThis as any).said=[], line=document.querySelector(".live-message")!, panel=line.closest("dialog")!;
      const note=()=>{ if(line.querySelector("code") || words.some(text=>line.textContent!.includes(text))) all.push(line.textContent!); };
      if(again) await new Promise<void>(done=>{ panel.addEventListener("close",()=>done(),{once:true}); panel.close(); });
      else window.dispatchEvent(new Event("focus"));
      note();
      new MutationObserver(note).observe(line,{childList:true,subtree:true,characterData:true});
    },[how==="focus"?"":"again",refusal,changed,"dave","erin"]);
    if(how!=="focus") await guest.locator("#liveShare").click();
    await giveAnswer(guest);
    await guest.waitForTimeout(300);
    assert.deepEqual(await guest.evaluate(()=>(globalThis as any).said),[]);
    if(how==="focus") {
      assert.equal(await line.textContent(),"");
      // It can be tried again, and a refusal of that is told.
      await enter.click();
      await line.filter({hasText:refusal}).waitFor();
      await pass.fill("sesame");
      await enter.click();
      await guest.locator(".live-text").waitFor();
    }
    await well(alice,guest);
  });

  await t.test("the panel follows the account, and nothing else begins while it signs out",{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const page=await person("alice"), out=button(page,"Sign out"), signin=page.locator('dialog a[href="/v1/live/login"]');
    const company=button(page,"Sign in with your organization"), original=page.getByRole("checkbox",{name:/original file/i});
    const focus=()=>page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    await page.locator("#liveShare").click();
    await original.check();
    await out.waitFor();
    assert.equal(await company.isVisible(),false);
    await page.context().clearCookies();
    await focus();
    await signin.waitFor();
    await company.waitFor();
    assert.equal(await out.count(),0);
    assert.equal(await original.count(),0);
    await page.context().addCookies([{name:"who",value:"alice",url:server.origin}]);
    await focus();
    await out.waitFor();
    assert.equal(await company.isVisible(),false);
    assert.equal(await original.isChecked(),false);
    await page.close();

    const {page:alice}=await share("nosos",fixture("Loom Yard.docx")), leave=button(alice,"Sign out");
    let asked=0;
    alice.on("request",req=>{ if(req.url().endsWith("/v1/live/signout")) asked++; });
    const held=await holdLogout(alice);
    await leave.click();
    const route=await held.route;
    assert.equal(await leave.getAttribute("aria-disabled"),"true");
    await leave.evaluate((el:HTMLElement)=>el.click());
    assert.equal(await alice.evaluate(()=>[...document.querySelectorAll("dialog .live-content,dialog aside,dialog .live-head-tools > :not(.live-signout)")]
      .every(el=>(el as HTMLElement).inert)),true);
    // Closing the panel does not stop it, and opening it again shows that it goes on.
    await alice.keyboard.press("Escape");
    await alice.locator("#liveShare").click();
    await alice.locator(".live-message").getByText("Signing out…").waitFor();
    await route.continue();
    await alice.locator(".live-message").filter({hasText:"You are signed out of Maktab"}).waitFor();
    assert.equal(asked,1);
    assert.ok(await alice.locator('dialog a[href="/v1/live/login"]').evaluate(el=>el===document.activeElement));
    assert.equal(await alice.locator("dialog .live-content").evaluate((el:HTMLElement)=>el.inert),false);
    await well(alice);
  });

  for(const sealed of [false,true]) await t.test("expired sign-in preserves "+(sealed?"a sealed branch":"unsent edits")+" until retry",async t=>{
    const {server,share,well}=await setup(t,browser);
    const {page,id}=await share("nosos",fixture("Loom Yard.docx"));
    const room=server.rooms.get(id), path=server.origin+"/v1/live/"+id+"/room";
    const card=page.getByRole("region",{name:"Unsent edits found"}), alert=page.locator(".live-message");
    const copy="Local draft awaiting sign-in";
    const counts=()=>page.evaluate(async()=>{
      const db=await new Promise<IDBDatabase>((resolve,reject)=>{
        const open=indexedDB.open("maktab-live");
        open.onsuccess=()=>resolve(open.result);
        open.onerror=()=>reject(open.error);
      });
      const stores=["edits","branches","meta"], tx=db.transaction(stores);
      const rows=await Promise.all(stores.map(name=>new Promise<number>((resolve,reject)=>{
        const request=tx.objectStore(name).count();
        request.onsuccess=()=>resolve(request.result);
        request.onerror=()=>reject(request.error);
      })));
      db.close();
      return rows;
    });
    const actor=createHash("sha256").update(id+"alice").digest("hex").slice(0,12);
    const deny=async(status:number,named?:string)=>{
      await page.route(path,route=>route.fulfill({status,json:{},headers:named?{"live-actor":named}:{}}),
        // Before anything is deleted the room is asked once more. Whoever has no access any more has none then either.
        {times:status===403 && named===actor?2:1});
      await page.reload();
      await alert.waitFor();
      assert.equal(await card.count(),0);
      assert.equal(await fields(page).count(),0);
    };
    const draft=async(text:string)=>{
      await page.evaluate(()=>{ WebSocket.prototype.send=()=>{}; });
      await fields(page).first().fill(text);
      await page.locator('output[data-state="local"]').waitFor();
      if(sealed) {
        [...room.sockets].find(s=>s.who==="alice").ws.close(4002);
        await card.waitFor();
      }
    };

    await draft(copy);
    const before=await counts();
    // Of a sealed branch there is also when to look at it again, and of each journal who has opened it last. Of
    // the document there is a mark that somebody began to open it.
    assert.ok(sealed?before[1]===1 && before[2]===3:before[0]>0 && before[2]===2);
    await deny(401);
    assert.match(await alert.innerText(),/Sign in to recover your edits/);
    assert.deepEqual(await counts(),before);
    // A real missing cookie gets 401 from the account endpoint but 403 from the room.
    await page.context().clearCookies();
    await page.reload();
    await alert.waitFor();
    assert.match(await alert.innerText(),/Sign in to recover your edits/);
    assert.deepEqual(await counts(),before);
    await page.context().addCookies([{name:"who",value:"alice",url:server.origin}]);
    await button(page,"Try again").click();
    if(sealed) {
      await card.getByRole("button",{name:"Open recovery copy"}).click();
      await card.getByRole("button",{name:"Save a separate copy"}).waitFor();
      assert.equal(room.store.row.rev,0);
    } else {
      await saved(page);
      assert.equal(server.stored(id).list()[0].text,copy);
    }
    assert.equal((await texts(page))[0],copy);
    if(!sealed) await draft("Another unsent edit");
    // A refusal that does not name this account may have been meant for nobody at all.
    const unsent=await counts();
    assert.ok(unsent[sealed?1:0]>0);
    for(const [status,named] of [[403,undefined],[403,"0".repeat(12)],[404,undefined],[404,actor]] as const) {
      await deny(status,named);
      assert.match(await alert.innerText(),status===403?/no access/:/That did not work/);
      assert.deepEqual(await counts(),unsent);
    }
    await deny(403,actor);
    assert.match(await alert.innerText(),/no access/);
    // Only that mark stays, and one that the journal has ended. They say nothing.
    assert.deepEqual(await counts(),[0,0,2]);
    await deny(401);
    assert.match(await alert.innerText(),/Sign in, then try again/);
    await page.addInitScript(()=>{ IDBFactory.prototype.open=()=>{ throw new DOMException("unavailable","SecurityError"); }; });
    await deny(sealed?403:401);
    assert.match(await alert.innerText(),sealed?/no access/:/Sign in, then try again/);
    await well(page);
  });

  await t.test("quota failure freezes editing and only a verified file releases the copy",async t=>{
    const {server,share,well}=await setup(t,browser);
    const {page,id}=await share("nosos",fixture("Loom Yard.docx"));
    await page.evaluate(()=>{
      const add=IDBObjectStore.prototype.add;
      IDBObjectStore.prototype.add=function(...args){
        if(this.name==="edits") throw new DOMException("full","QuotaExceededError");
        return add.apply(this,args);
      };
    });
    await fields(page).first().fill("Kept in the copy");
    const card=page.getByRole("region",{name:"Unsent edits found"});
    await card.locator('output[data-state="error"]').waitFor();
    assert.equal(await fields(page).first().getAttribute("readonly"),"");
    await page.evaluate(()=>{
      let bytes:Uint8Array;
      (window as any).showSaveFilePicker=async()=>({
        createWritable:async()=>({write:async(data:Uint8Array)=>{bytes=data;},close:async()=>{}}),
        getFile:async()=>({arrayBuffer:async()=>bytes.buffer}),
      });
    });
    await card.getByRole("button",{name:"Save a separate copy"}).click();
    await card.waitFor({state:"detached"});
    assert.equal(server.rooms.get(id).store.row.rev,0);
    await well(page);
  });

  await t.test("the unsent changes alert survives an offline editor's downgrade",async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    server.grant(id,"bob","editor");
    const bob=await person("bob","en","nosos","#live/"+id);
    await same(server,id,[alice,bob]);
    server.offline("bob");
    await bob.locator('output[data-state="offline"]').waitFor();
    await fields(bob).first().focus();
    await bob.keyboard.type("x");
    await t.waitFor(async()=>assert.equal((await kept(bob)).length,1));
    server.grant(id,"bob","viewer");
    server.online("bob");
    await bob.evaluate(()=>window.dispatchEvent(new Event("online")));
    await saved(bob);
    assert.equal(await fields(bob).first().getAttribute("readonly"),"");
    assert.match(await bob.getByRole("alert").innerText(),/you can no longer edit this document/);
    await well(alice,bob);
  });

  await t.test("no key is lost while somebody else writes in the same paragraph",{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    server.grant(id,"bob","editor");
    const bob=await person("bob","en","nosos","#live/"+id);
    const [first]=await same(server,id,[alice,bob]);
    await fields(alice).first().focus();
    await fields(bob).first().focus();
    // Safari once lost about one key in twenty here.
    let head="", tail="";
    for(let i=0;i<10;i++) {
      await Promise.all([alice.keyboard.press("Control+End"),bob.keyboard.press("Control+Home")]);
      await Promise.all([alice.keyboard.type("abcdef"),bob.keyboard.type("من بوب ")]);
      head+="من بوب "; tail+="abcdef";
      assert.equal((await same(server,id,[alice,bob]))[0],head+first+tail,"round "+i);
    }
    await well(alice,bob);
  });

  await t.test("composed words wait for their end, and nobody moves them meanwhile",{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("nosos",fixture("دار الخزف.docx"));
    server.grant(id,"bob","editor");
    const bob=await person("bob","en","nosos","#live/"+id);
    const [first]=await same(server,id,[alice,bob]);
    await fields(alice).first().evaluate((area:HTMLTextAreaElement)=>{
      area.focus();
      area.setSelectionRange(area.value.length,area.value.length);
      area.dispatchEvent(new CompositionEvent("compositionstart",{bubbles:true}));
      area.setRangeText("に",area.value.length,area.value.length,"end");
      area.dispatchEvent(new InputEvent("input",{bubbles:true,isComposing:true}));
    });
    await fields(bob).first().focus();
    await bob.keyboard.press("Control+Home");
    await bob.keyboard.type("Bob ");
    await saved(bob);
    assert.equal(server.stored(id).list()[0].text,"Bob "+first);
    assert.equal((await texts(alice))[0],first+"に");
    await fields(alice).first().evaluate((area:HTMLTextAreaElement)=>{
      area.setRangeText("日本",area.value.length-1,area.value.length,"end");
      area.dispatchEvent(new CompositionEvent("compositionend",{bubbles:true,data:"日本"}));
    });
    assert.equal((await same(server,id,[alice,bob]))[0],"Bob "+first+"日本");
    // The caret is still behind the word.
    assert.equal(await fields(alice).first().evaluate((area:HTMLTextAreaElement)=>area.selectionStart),("Bob "+first+"日本").length);
    await well(alice,bob);
  });

  await t.test("a workbook: cells and formulas on several sheets",{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("jadawel",fixture("sales-ar-light.xlsx"));
    server.grant(id,"bob","editor");
    const bob=await person("bob","ar","jadawel","#live/"+id);
    await saved(bob);
    const put=async(page:Page,cell:string,value:string)=>{
      const where=page.locator("input.live-where").first();
      await where.fill(cell);
      await where.press("Enter");
      const field=page.locator('.live-tools input[maxlength="10666"]');
      await field.fill(value);
      await field.press("Enter");
    };
    await radio(alice,"CSV").click();
    await button(bob,"إضافة ورقة").click();
    await radio(alice,"CSV").waitFor({state:"hidden"});
    assert.equal(await radio(alice,"TSV").count(),0);
    assert.equal(await radio(alice,"ODS").getAttribute("aria-checked"),"true");
    await Promise.all([put(alice,"H40","=SUM(A1:A3)"),put(bob,"B2","مرحبا")]);
    await put(alice,"H41","7");
    await Promise.all([saved(alice),saved(bob)]);
    const sheets=server.stored(id).list();
    assert.equal(sheets[0].attrs["c:39:7"],"=SUM(A1:A3)");
    assert.equal(sheets[0].attrs["c:40:7"],"7");
    assert.equal(sheets.at(-1).attrs["c:1:1"],"مرحبا");
    await bob.locator(".live-content").getByRole("tab").first().click();
    await bob.locator('td[data-cell="39,7"]').filter({hasText:"=SUM(A1:A3)"}).waitFor();
    await bob.locator('td[data-cell="41,7"].live-here').waitFor();
    // Typing on the grid starts a cell, and Delete empties it.
    await bob.locator('td[data-cell="40,7"]').click();
    await bob.keyboard.press("Delete");
    await alice.waitForFunction(()=>document.querySelector('td[data-cell="40,7"]')?.textContent==="");
    await alice.locator('td[data-cell="40,7"]').click();
    await alice.keyboard.type("42");
    await alice.keyboard.press("Enter");
    await bob.locator('td[data-cell="40,7"]').filter({hasText:/^42$/}).waitFor();
    await well(alice,bob);
  });

  await t.test("slides, diagrams and PDF notes: things are moved, written, connected and deleted",{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const drag=async(page:Page,box:any,dx:number,dy:number)=>{
      const at=await box.boundingBox();
      await page.mouse.move(at.x+at.width/2,at.y+at.height/2);
      await page.mouse.down();
      await page.mouse.move(at.x+at.width/2+dx/2,at.y+at.height/2+dy/2);
      await page.mouse.move(at.x+at.width/2+dx,at.y+at.height/2+dy);
      await page.mouse.up();
    };
    const pair=async(app:string,file:string)=>{
      const {page:alice,id}=await share(app,fixture(file));
      server.grant(id,"bob","editor");
      const bob=await person("bob","ar",app,"#live/"+id);
      await saved(bob);
      return {alice,bob,id,find:(node:string)=>server.stored(id).get(node)};
    };
    {
      const {alice,bob,id,find}=await pair("shara2e7","Tideline-light.pptx");
      const slides=server.stored(id).list().filter((n:any)=>n.kind==="slide");
      assert.equal(await bob.locator(".live-content").getByRole("tab").count(),slides.length);
      await button(alice,"Add text").click();
      await alice.keyboard.type("New shape");
      const box=bob.locator(".live-shape").filter({hasText:"New shape"});
      await box.waitFor();
      const name=(await box.getAttribute("data-id"))!, before=find(name).attrs.at.split(",").map(Number);
      await Promise.all([drag(bob,box,60,30),alice.keyboard.type("!")]);
      await bob.waitForFunction(id=>document.querySelector(`[data-id="${id}"]`)?.textContent==="New shape!",name);
      await saved(bob);
      const after=find(name).attrs.at.split(",").map(Number);
      assert.ok(after[0]>before[0]+20 && after[1]>before[1]+10,after.join());
      await alice.locator('.live-side input[name="size"]').first().fill("333");
      await alice.keyboard.press("Tab");
      await bob.waitForFunction(id=>parseFloat((document.querySelector(`[data-id="${id}"]`) as HTMLElement).style.width)>25,name);
      await button(alice,"Add slide").click();
      await bob.waitForFunction(count=>document.querySelectorAll('.live-content [role="tab"]').length===count,slides.length+1);
      await well(alice,bob);
    }
    {
      const {alice,bob,id}=await pair("rosoom","Contract_approval.drawio");
      const count=(kind:string)=>server.stored(id).list().filter((n:any)=>n.kind===kind).length;
      const [nodes,lines]=[count("node"),count("connector")];
      assert.ok(lines>1 && await bob.locator("svg g").count()===lines);
      await button(alice,"Add node").click();
      await alice.keyboard.type("Archive");
      const added=bob.locator(".live-node").filter({hasText:"Archive"});
      await added.waitFor();
      await added.focus();
      await button(bob,"ربط بـ…").click();
      await bob.locator(".live-node").filter({hasNotText:"Archive"}).first().focus();
      await alice.waitForFunction(count=>document.querySelectorAll("svg g").length===count,lines+1);
      await added.focus();
      await bob.keyboard.press("Delete");
      await alice.waitForFunction(()=>![...document.querySelectorAll(".live-node")].some(n=>n.textContent==="Archive"));
      await saved(bob);
      assert.equal(count("node"),nodes);
      await well(alice,bob);
    }
    {
      const {alice,bob,id}=await pair("wathaeq","agreement-ar.pdf");
      const revision=server.stored(id).revision;
      assert.match(revision,/^[0-9a-f]{64}$/);
      await button(alice,"Add note").click();
      await alice.keyboard.type("راجع البند");
      await bob.locator('.live-note[title="راجع البند"]').waitFor();
      await button(bob,"إضافة تمييز").click();
      await alice.locator(".live-highlight").waitFor();
      await saved(bob);
      assert.equal(server.stored(id).revision,revision);
      await well(alice,bob);
    }
  });

  await t.test("what others do takes neither the focus nor a click that has begun",{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    server.grant(id,"bob","editor");
    const bob=await person("bob","en","nosos","#live/"+id);
    await same(server,id,[alice,bob]);
    let count=0;
    /** Alice writes one letter at the end of the second paragraph, and Bob's page has shown it for long enough to draw everything again. */
    const elsewhere=async()=>{
      count++;
      await fields(alice).nth(1).focus();
      await alice.keyboard.press("Control+End");
      await alice.keyboard.type("+");
      await bob.waitForFunction(count=>[...document.querySelectorAll<HTMLTextAreaElement>(".live-text > .live-words > textarea")].some(area=>area.value.endsWith("+".repeat(count))),count);
      await bob.waitForTimeout(350);
    };
    /** Bob types the words, and something happens between the letters. */
    const typed=async(words:string,between:()=>Promise<unknown>)=>{
      for(const [i,letter] of [...words].entries()){ if(i && i<4) await between(); await bob.keyboard.type(letter); }
    };
    const press=async(target:any,between:()=>Promise<unknown>)=>{
      // Raw mouse events do not scroll the Room pane like locator.click().
      await target.scrollIntoViewIfNeeded();
      const box=(await target.boundingBox())!;
      await bob.mouse.move(box.x+box.width/2,box.y+box.height/2);
      await bob.mouse.down();
      await between();
      await bob.mouse.up();
    };

    // A comment on words in the paragraph that Alice writes in.
    await fields(bob).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,area.value.length); });
    const comment=bob.getByPlaceholder("Comment on the selection");
    await comment.focus();
    await typed("Shorter, please",elsewhere);
    assert.equal(await comment.inputValue(),"Shorter, please");
    await bob.keyboard.press("Enter");
    const article=bob.locator("article"), reply=article.getByPlaceholder("Write a reply");
    await article.getByText("Shorter, please").waitFor();
    // The words it is about change while Bob writes a reply.
    const within=async()=>{
      await fields(alice).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(1,1); });
      const before=await article.getByRole("button").first().textContent();
      await alice.keyboard.type("y");
      await bob.waitForFunction(before=>document.querySelector("article button")!.textContent!==before,before);
    };
    await reply.focus();
    await typed("I agree",within);
    assert.equal(await reply.inputValue(),"I agree");
    await bob.keyboard.press("Enter");
    await article.getByText("I agree").waitFor();
    await press(article.getByRole("button",{name:"Resolve"}),within);
    await bob.locator("article.live-settled").waitFor();

    // A click on somebody goes to where they are, also if they moved while the mouse was down.
    await tab(bob,"People").click();
    const chip=bob.locator(".live-person");
    await chip.waitFor();
    await bob.locator("aside").getByText("2 active",{exact:true}).waitFor();
    assert.equal(await tab(bob,"Invite").count(),0);
    assert.equal(await button(bob,"Revoke access").count(),0);
    await press(chip,async()=>{
      const before=await chip.textContent();
      await fields(alice).nth(3).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,area.value.length); });
      await bob.waitForFunction(before=>document.querySelector(".live-person")!.textContent!==before,before);
    });
    await bob.waitForFunction(()=>document.activeElement===document.querySelectorAll(".live-text > .live-words > textarea")[3]);

    // A paragraph above the one Bob is writing in is deleted.
    await fields(bob).nth(4).focus();
    await bob.keyboard.press("Control+End");
    const own=await fields(bob).nth(4).inputValue();
    await typed(" one two",async()=>{
      const many=await fields(bob).count();
      await fields(alice).first().focus();
      await button(alice,"Delete paragraph").click();
      await bob.waitForFunction(many=>document.querySelectorAll(".live-text > .live-words > textarea").length<many,many);
    });
    assert.equal((await same(server,id,[alice,bob]))[1],own+" one two");
    await well(alice,bob);
  });

  await t.test("a click on a cell counts while somebody else writes in the sheet",{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("jadawel",fixture("sales-en-light.xlsx"));
    server.grant(id,"bob","editor");
    const bob=await person("bob","en","jadawel","#live/"+id);
    await saved(bob);
    const box=(await bob.locator('[data-cell="4,2"]').boundingBox())!;
    await bob.mouse.move(box.x+box.width/2,box.y+box.height/2);
    await bob.mouse.down();
    await alice.locator('[data-cell="0,8"]').click();
    await alice.keyboard.type("77");
    await alice.keyboard.press("Enter");
    await bob.locator('[data-cell="0,8"]').getByText("77").waitFor();
    await bob.mouse.up();
    await bob.locator('[data-cell="4,2"][aria-selected="true"]').waitFor();
    await well(alice,bob);
  });

  await t.test("the document that is open is shared with its edits, or not at all",{timeout:60000},async t=>{
    const {server,person,well}=await setup(t,browser);
    const alice=await person("alice"), file=readFileSync(fixture("Loom Yard.docx"));
    /** What the launcher gives: the original and the edits after it. */
    const holds=(pending:number|null)=>alice.evaluate(({data,pending})=>{
      const original=Uint8Array.from(atob(data),char=>char.charCodeAt(0));
      const head=new TextEncoder().encode(JSON.stringify({version:2,format:"docx",originalBytes:original.length,acknowledged:0,pending})+"\n");
      Object.assign(globalThis,{maktabLocalCopy:()=>pending===null?null:new Uint8Array([...head,...original,...new Uint8Array(pending*5)])});
    },{data:file.toString("base64"),pending});
    const says=(text:string)=>alice.locator("dialog").getByText(text).waitFor();
    // Without the launcher's part there is no such button.
    await alice.locator("#liveShare").click();
    await button(alice,"Start an empty one").waitFor();
    assert.equal(await button(alice,"Share the open document").count(),0);
    await alice.keyboard.press("Escape");

    await holds(null);
    await alice.locator("#liveShare").click();
    await button(alice,"Share the open document").click();
    await says("No document is open.");
    // An edit that cannot be read is not left out silently.
    await holds(1);
    await button(alice,"Share the open document").click();
    await says("Not all of your latest edits could be read. Save the document and choose the file.");
    assert.doesNotMatch(alice.url(),/#live/);
    await holds(0);
    // Consent for the original belongs to the account that saw the offer.
    const original=alice.getByRole("checkbox",{name:/original file/i});
    await original.check();
    await alice.route("**/v1/live",route=>route.fulfill({json:{subject:"bob",originalUploadFormats:["docx"]},headers:{"live-session":"canary"}}),{times:1});
    await button(alice,"Share the open document").click();
    await says("Nothing was uploaded.");
    assert.equal(server.rooms.size,0);
    assert.equal(await original.isChecked(),false);
    await button(alice,"Share the open document").click();
    await saved(alice);
    const id=/#live\/(.*)/.exec(alice.url())![1];
    assert.ok((await same(server,id,[alice])).length>5);
    await well(alice);
  });

  await t.test("versions are named, looked at and brought back, by who may",{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    server.grant(id,"vera","viewer");
    const before=await same(server,id,[alice]);
    const history=alice.getByRole("dialog",{name:"Version history",exact:true});
    const write=async(text:string)=>{ await fields(alice).first().fill(text); await same(server,id,[alice]); };
    await write("The second draft");
    await button(alice,"Version history").click();
    await history.getByLabel("Name this version").fill("Second draft");
    await history.getByRole("button",{name:"Save",exact:true}).click();
    await history.getByRole("button",{name:/^Second draft/}).waitFor();
    assert.equal(await history.locator(".version-row").count(),2);
    // Escape closes the window over the panel, and not the panel.
    await alice.keyboard.press("Escape");
    await history.waitFor({state:"detached"});
    assert.ok(await button(alice,"Version history").evaluate(el=>el===document.activeElement));
    await write("The third draft");
    await alice.keyboard.press("Escape");
    await alice.locator("#liveShare").click();
    await button(alice,"Version history").click();
    await history.getByRole("button",{name:/^Second draft/}).click();
    await history.locator(".code-added").getByText("The second draft",{exact:true}).waitFor();
    assert.equal(await history.locator(".code-added").count(),1);
    // The number of a changed line is small print on the colour that marks it.
    for(const theme of ["dark","light"]) {
      const seen=await history.locator(".code-added .code-ln").evaluate((number,theme)=>{
        const root=document.documentElement, was=root.dataset.theme;
        root.dataset.theme=theme;
        const light=(css:string)=>{ const c=document.createElement("canvas").getContext("2d",{willReadFrequently:true})!; c.fillStyle=css; c.fillRect(0,0,1,1);
          return [...c.getImageData(0,0,1,1).data].slice(0,3).map(v=>{ v/=255; return v<=.03928?v/12.92:((v+.055)/1.055)**2.4; }).reduce((n,v,i)=>n+v*[.2126,.7152,.0722][i]!,0); };
        const [a,b]=[getComputedStyle(number).color,getComputedStyle(number.closest(".code-added")!).backgroundColor].map(light).sort((x,y)=>y-x) as [number,number];
        if(was===undefined) delete root.dataset.theme; else root.dataset.theme=was;
        return (a+.05)/(b+.05);
      },theme);
      assert.ok(seen>=5,theme+" "+seen);
    }
    await history.getByRole("button",{name:"Side by side",exact:true}).click();
    await history.getByRole("group",{name:"Now",exact:true}).getByText("The third draft",{exact:true}).waitFor();
    // Only to look changed nothing.
    assert.equal((await texts(alice))[0],"The third draft");
    await history.getByRole("button",{name:/^Original/}).click();
    await history.getByRole("button",{name:"Restore",exact:true}).click();
    await alice.getByRole("status").getByText("Version restored",{exact:true}).waitFor();
    assert.deepEqual(await same(server,id,[alice]),before);
    await button(alice,"Version history").click();
    await history.getByRole("button",{name:/^Restored/}).waitFor();
    await history.getByRole("button",{name:/^Auto-save/}).click();
    await history.locator(".code-added").getByText("The third draft",{exact:true}).waitFor();
    // It already looks like the newest one.
    await history.getByRole("button",{name:/^Restored/}).click();
    await history.getByRole("button",{name:"Restore",exact:true}).click();
    await alice.getByText("The document already looks like this version.",{exact:true}).waitFor();
    // Bob writes while Alice looks at an old version. Hers has his words by then, but she has not
    // compared them: it takes another look before they are put away.
    server.grant(id,"bob","editor");
    const bob=await person("bob","en","nosos","#live/"+id);
    await saved(bob);
    await history.getByRole("button",{name:/^Second draft/}).click();
    await history.locator(".code-added").getByText("The second draft",{exact:true}).waitFor();
    await fields(bob).nth(1).fill("Written meanwhile");
    await same(server,id,[alice,bob]);
    await history.getByRole("button",{name:"Restore",exact:true}).click();
    await alice.getByText("Somebody changed the document. Check the preview again, then restore.",{exact:true}).waitFor();
    assert.equal((await texts(alice))[1],"Written meanwhile");
    await history.getByRole("button",{name:"Restore",exact:true}).click();
    await alice.getByRole("status").getByText("Version restored",{exact:true}).waitFor();
    assert.equal((await same(server,id,[alice,bob]))[0],"The second draft");
    // A reader sees versions when the owner lets them, and has no way to bring one back.
    const vera=await person("vera","ar","nosos","#live/"+id);
    await saved(vera);
    assert.equal(await button(vera,"سجل الإصدارات").count(),0);
    await button(alice,"Manage access").click();
    await alice.getByRole("checkbox",{name:"Viewers can see earlier versions"}).check();
    await alice.waitForFunction(()=>!document.querySelector(".juice-toast"));
    // Vera hears of it where she is.
    await button(vera,"سجل الإصدارات").click();
    await vera.getByRole("button",{name:/^مستعادة/}).first().click();
    await vera.locator(".code-block").waitFor();
    assert.equal(await vera.getByRole("button",{name:"استعادة",exact:true}).count(),0);
    assert.equal(await vera.getByLabel("اسم هذا الإصدار").count(),0);
    await alice.getByRole("checkbox",{name:"Viewers can see earlier versions"}).uncheck();
    await vera.locator("dialog.juice").waitFor({state:"detached"});
    assert.equal(await button(vera,"سجل الإصدارات").count(),0);
    await well(alice,bob,vera);
  });

  for(const lang of ["en","ar"]) await t.test("somebody is called by name, and gets there, in "+lang,{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    server.grant(id,"bob","editor"); server.grant(id,"carol","commenter"); server.grant(id,"vera","viewer");
    const [bob,carol]=[await person("bob",lang,"nosos","#live/"+id),await person("carol",lang,"nosos","#live/"+id)];
    await saved(bob); await saved(carol);
    await fields(carol).nth(1).focus();
    const comment=carol.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection"), names=carol.getByRole("listbox",{name:ar?"الأشخاص":"People"});
    await comment.click();
    await carol.keyboard.type("me@example ");
    assert.equal(await names.count(),0);
    await carol.keyboard.type("@");
    await names.waitFor();
    // Everybody but Carol. Those who are here come first.
    assert.equal(await names.getByRole("option").count(),3);
    // All of them can be seen, with the field they belong to.
    assert.deepEqual(await names.evaluate(menu=>[...menu.children,document.activeElement!].map(node=>{
      const {left,right,top,bottom}=node.getBoundingClientRect(), hit=document.elementFromPoint((left+right)/2,(top+bottom)/2); return !!hit && node.contains(hit); })),[true,true,true,true]);
    const chosen=()=>names.locator('[aria-selected="true"] bdi').textContent();
    const first=await chosen();
    await carol.keyboard.press("ArrowDown");
    assert.notEqual(await chosen(),first);
    await carol.keyboard.press("ArrowUp");
    assert.equal(await comment.getAttribute("aria-activedescendant"),await names.locator('[aria-selected="true"]').getAttribute("id"));
    await carol.keyboard.press("Escape");
    assert.equal(await names.count(),0);
    assert.ok(await comment.evaluate(el=>el===document.activeElement));
    const role=names.getByRole("option").filter({hasText:ar?"محرّر":"Editor"});
    await carol.keyboard.type(ar?"محر":"edi");
    await role.waitFor();
    assert.equal(await names.getByRole("option").count(),1);
    const handle=(await role.locator("bdi").textContent())!;
    // The first Enter takes the name. Only the next one sends.
    await carol.keyboard.press("Enter");
    assert.equal(await comment.inputValue(),"me@example @"+handle+" ");
    await carol.keyboard.type(ar?"راجع هذا":"please check");
    await carol.keyboard.press("Enter");
    await carol.locator("article .mention-chip").getByText("@"+handle,{exact:true}).waitFor();
    const calls=button(bob,ar?"إشارات غير مقروءة (1)":"Unread mentions (1)");
    await calls.waitFor();
    assert.equal(await bob.locator(".badge-red").textContent(),"1");
    assert.equal(await alice.locator(".badge-red").isVisible(),false);
    await tab(bob,ar?"الأشخاص":"People").click();
    await calls.click();
    await bob.locator(".inbox-open").click();
    await bob.waitForFunction(words=>document.activeElement?.matches("article > p.live-called") && document.activeElement.textContent!.includes(words),ar?"راجع هذا":"please check");
    await button(bob,ar?"إشارات غير مقروءة":"Unread mentions").waitFor();
    // Vera only reads. She is called in the last of several replies, and gets to that one.
    const vera=await person("vera",lang,"nosos","#live/"+id);
    await saved(vera);
    const reply=bob.locator("article").getByPlaceholder(ar?"رد":"Reply"), send=bob.locator("article").getByRole("button",{name:ar?"رد":"Reply",exact:true});
    for(const text of [ar?"الأول":"The first",ar?"الثاني":"The second","@vera "+(ar?"انظر هنا":"look here")]) {
      await reply.fill(text);
      await send.click();
      await bob.locator("article > p").getByText(text.replace("@vera ",""),{exact:false}).waitFor();
    }
    await button(vera,ar?"إشارات غير مقروءة (1)":"Unread mentions (1)").click();
    await vera.locator(".inbox-open").click();
    await vera.waitForFunction(words=>document.activeElement?.matches("article > p.live-called") && document.activeElement.textContent!.includes(words),ar?"انظر هنا":"look here");
    assert.equal(await vera.locator(".live-called").count(),1);
    // Somebody else writes: she is still where she was led.
    await reply.fill(ar?"بعد ذلك":"After that");
    await send.click();
    await vera.locator("article > p").getByText(ar?"بعد ذلك":"After that").waitFor();
    assert.equal(await vera.locator(".live-called").count(),1);
    // Read is read, also after a reload.
    await bob.reload();
    await saved(bob);
    await button(bob,ar?"إشارات غير مقروءة":"Unread mentions").click();
    await bob.getByText(ar?"لا إشارات غير مقروءة":"No unread mentions",{exact:true}).waitFor();
    await well(alice,bob,carol,vera);
  });

  await t.test("the owner sees everybody with access, and a change counts at once",{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    await button(alice,"Manage access").click();
    const access=alice.getByRole("dialog",{name:"Share this document",exact:true}), {policy}=server.rooms.get(id).store.row;
    await access.getByLabel("Account ID").fill("bob");
    await access.getByLabel("Role",{exact:true}).selectOption("editor");
    await access.getByRole("button",{name:"Invite",exact:true}).click();
    const row=access.getByRole("listitem").filter({hasText:"bob"});
    await row.waitFor();
    const bob=await person("bob","en","nosos","#live/"+id);
    await saved(bob);
    assert.equal(await button(bob,"Manage access").count(),0);
    await bob.locator("aside").getByText("Editor · Saved",{exact:true}).waitFor();
    await row.getByRole("combobox").selectOption("viewer");
    await bob.locator("aside").getByText("Viewer · Saved",{exact:true}).waitFor();
    assert.equal(await fields(bob).first().getAttribute("readonly")!==null,true);
    await access.getByLabel("Link access",{exact:true}).selectOption("commenter");
    await access.getByRole("button",{name:"Create link",exact:true}).click();
    const link=access.getByLabel("Link",{exact:true});
    await link.waitFor();
    const secret=new URL(await link.inputValue()).pathname.slice(3);
    // Without an account it is only for reading, and says how to do more.
    const guest=await person("","en","nosos","#s/"+secret);
    await button(guest,"Open the shared document").click();
    await saved(guest);
    await guest.getByRole("alert").getByText("To comment, sign in and open the link again.").waitFor();
    assert.equal(await guest.getByPlaceholder("Comment on the selection").count(),0);
    const carol=await person("carol","en","nosos","#s/"+secret);
    await button(carol,"Open the shared document").click();
    await saved(carol);
    await carol.getByPlaceholder("Comment on the selection").waitFor();
    // Dora may read already. The link gives her more, and its end leaves her what she had.
    server.grant(id,"dora","viewer");
    const dora=await person("dora","en","nosos","#s/"+secret);
    await button(dora,"Open the shared document").click();
    await dora.getByPlaceholder("Comment on the selection").waitFor();
    await alice.keyboard.press("Escape");
    await button(alice,"Manage access").click();
    const lifted=access.getByRole("listitem").filter({hasText:"dora"});
    await lifted.getByText("by link",{exact:true}).waitFor();
    // Less than the link gives cannot be chosen beside it.
    assert.deepEqual(await lifted.getByRole("combobox").locator("option").allTextContents(),["Commenter","Editor"]);
    await access.getByRole("button",{name:"Revoke link",exact:true}).click();
    for(const page of [guest,carol]) await page.locator('output[data-state="revoked"]').waitFor();
    await dora.locator("aside").getByText("Viewer · Saved",{exact:true}).waitFor();
    assert.equal(await dora.getByPlaceholder("Comment on the selection").count(),0);
    await row.getByRole("button",{name:"Revoke access",exact:true}).click();
    await bob.locator('output[data-state="revoked"]').waitFor();
    await row.waitFor({state:"detached"});
    assert.equal(await access.getByRole("listitem").count(),2);
    assert.deepEqual(Object.keys(server.rooms.get(id).store.row.policy.grants),["dora"]);
    assert.equal(policy.owner,"alice");
    await well(alice,bob,carol,dora,guest);
  });

  for(const lang of ["en","ar"]) await t.test("an editor can settle a cell conflict after reopening a refused sheet in "+lang,{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("jadawel",fixture("sales-en-light.xlsx"));
    server.grant(id,"bob","editor");
    const bob=await person("bob",lang,"jadawel","#live/"+id), ar=lang==="ar";
    await saved(bob);
    const cell=(page:Page)=>page.locator('[data-cell="2,8"]');
    const put=async(page:Page,text:string)=>{
      await cell(page).click();
      await page.keyboard.type(text);
      await page.keyboard.press("Enter");
    };
    // Refuse only this connection, leaving the edit on Bob's device.
    const original=await cell(alice).textContent();
    const {ws}=[...server.rooms.get(id).sockets].find(s=>s.who==="bob");
    ws.removeAllListeners("message");
    await put(bob,"77");
    await bob.locator('output[data-state="local"]').waitFor();
    await bob.locator(".live-sheet .conflict-card[hidden]").waitFor({state:"attached"});
    ws.close(4002);
    const recovery=bob.locator(".recovery-prompt"), discard=ar?"تجاهل":"Discard";
    await recovery.waitFor();
    assert.equal(await button(bob,ar?"إضافة ورقة":"Add sheet").isDisabled(),true);
    assert.equal(await bob.locator(".live-sheet .conflict-card").count(),0);
    await recovery.getByRole("button",{name:discard,exact:true}).click();
    const confirm=bob.getByRole("dialog",{name:ar?"هل تريد تجاهل هذه التعديلات؟":"Discard these edits?"});
    await confirm.getByRole("button",{name:discard,exact:true}).click();
    await saved(bob);
    assert.equal(await cell(bob).textContent(),original);

    server.offline("bob");
    await bob.locator('output[data-state="offline"]').waitFor();
    await put(bob,"=1+1");
    await put(alice,"=2+2");
    await saved(alice);
    server.online("bob");
    await saved(bob);
    const marked=(page:Page)=>cell(page).and(page.locator(".sheet-cell-conflict"));
    for(const page of [alice,bob]) await marked(page).waitFor();
    await cell(bob).click();
    const card=bob.locator(".conflict-card"), keep=ar?"إبقاء الحالية":"Keep current";
    await card.waitFor();
    for(const name of [keep,ar?"استعادة الصيغة الأخرى":"Restore other formula",ar?"تجاهل":"Dismiss"]) {
      assert.ok(await card.getByRole("button",{name,exact:true}).isEnabled(),name);
    }
    const current=await cell(bob).textContent();
    await card.getByRole("button",{name:keep,exact:true}).click();
    for(const page of [alice,bob]) {
      await marked(page).waitFor({state:"detached"});
      assert.equal(await cell(page).textContent(),current);
    }
    await well(alice,bob);
  });

  await t.test("two formulas for one cell: keep one, take the other, or leave it",{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("jadawel",fixture("sales-en-light.xlsx"));
    server.grant(id,"bob","editor"); server.grant(id,"vera","viewer");
    const [bob,vera]=[await person("bob","en","jadawel","#live/"+id),await person("vera","en","jadawel","#live/"+id)];
    await saved(bob); await saved(vera);
    const cell=(page:Page,at:string)=>page.locator('[data-cell="'+at+'"]');
    const put=async(page:Page,at:string,text:string)=>{ await cell(page,at).click(); await page.keyboard.type(text); await page.keyboard.press("Enter"); };
    /** Bob writes a cell without a connection, and Alice the same one a moment later. */
    const clash=async(at:string,his:string,hers:string)=>{
      server.offline("bob");
      await bob.locator('output[data-state="offline"]').waitFor();
      await put(bob,at,his);
      await alice.waitForTimeout(5);
      await put(alice,at,hers);
      await saved(alice);
      server.online("bob");
      await saved(bob);
      await cell(alice,at).and(alice.locator(".sheet-cell-conflict")).waitFor();
      await cell(alice,at).click();
    };
    const card=(page:Page)=>page.getByRole("region",{name:/^Cell .* changed$/});
    await clash("2,8","=1+1","=2+2");
    await alice.getByRole("region",{name:"Cell I3 changed"}).getByText("Two people edited the same formula.").waitFor();
    assert.deepEqual((await card(alice).locator(".formula-pill").allTextContents()).sort(),["=1+1","=2+2"]);
    // Who may not edit is not told, and not shown what is not there any more.
    await cell(vera,"2,8").click();
    assert.equal(await vera.locator(".sheet-cell-conflict").count(),0);
    assert.equal(await card(vera).count(),0);
    const shown=async(page:Page,at:string)=>page.locator('[data-cell="'+at+'"]').textContent();
    const current=await shown(alice,"2,8");
    await card(alice).getByRole("button",{name:"Keep current",exact:true}).click();
    // It is settled for everybody.
    for(const page of [alice,bob]) await page.waitForFunction(()=>!document.querySelector(".sheet-cell-conflict"));
    assert.equal(await shown(bob,"2,8"),current);

    await clash("3,8","=3+3","=4+4");
    const now=await shown(alice,"3,8"), other=now==="=3+3"?"=4+4":"=3+3";
    await card(alice).getByRole("button",{name:"Restore other formula",exact:true}).click();
    await cell(bob,"3,8").getByText(other,{exact:true}).waitFor();
    await alice.locator(".juice-toast").getByRole("button",{name:"Undo",exact:true}).click();
    await cell(bob,"3,8").getByText(now!,{exact:true}).waitFor();
    for(const page of [alice,bob]) await page.waitForFunction(()=>!document.querySelector(".sheet-cell-conflict"));

    // Bob writes a third formula after Alice has decided and before the room hears of it.
    await clash("5,8","=5+5","=6+6");
    let go!:()=>void;
    const held=new Promise<void>(resolve=>go=resolve);
    await alice.route("**/settle",async route=>{ await held; await route.continue(); });
    await card(alice).getByRole("button",{name:"Restore other formula",exact:true}).click();
    await put(bob,"5,8","=7+7");
    await saved(bob);
    await cell(alice,"5,8").getByText("=7+7",{exact:true}).waitFor();
    go();
    await alice.getByText("The document changed meanwhile. Try again.",{exact:true}).waitFor();
    for(const page of [alice,bob]) assert.equal(await shown(page,"5,8"),"=7+7");
    await alice.unroute("**/settle");
    // The old formula is not offered any more, only that this is as it should be.
    await cell(alice,"5,8").click();
    assert.equal(await card(alice).getByRole("button",{name:"Restore other formula",exact:true}).isVisible(),false);
    await card(alice).getByRole("button",{name:"Keep current",exact:true}).click();
    for(const page of [alice,bob]) await page.waitForFunction(()=>!document.querySelector(".sheet-cell-conflict"));
    assert.equal(await shown(bob,"5,8"),"=7+7");

    await clash("4,8","12","13");
    await cell(bob,"4,8").and(bob.locator(".sheet-cell-conflict")).waitFor();
    await card(alice).getByRole("button",{name:"Dismiss",exact:true}).click();
    await alice.waitForFunction(()=>!document.querySelector(".sheet-cell-conflict"));
    // That was only for Alice. Bob can still decide.
    await cell(bob,"4,8").click();
    await card(bob).getByText("Two people edited the same value.").waitFor();
    await well(alice,bob,vera);
  });

  for(const lang of ["en","ar"]) await t.test("a decision that is answered late belongs to the document it was made in, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    await first.close();
    server.grant(id,"bob","editor");
    const [page,bob]=[await person("alice",lang,"jadawel","#live/"+id),await person("bob",lang,"jadawel","#live/"+id)];
    await saved(page); await saved(bob);
    const cell=(p:Page,at:string)=>p.locator('[data-cell="'+at+'"]');
    const put=async(p:Page,at:string,text:string)=>{ await cell(p,at).click(); await p.keyboard.type(text); await p.keyboard.press("Enter"); };
    const contested=(p:Page,at:string)=>cell(p,at).and(p.locator(".sheet-cell-conflict"));
    const card=page.getByRole("region",{name:ar?/^تغيّرت الخلية/:/^Cell .* changed$/}), restore=card.getByRole("button",{name:ar?"استعادة الصيغة الأخرى":"Restore other formula",exact:true});
    const undo=page.locator(".juice-toast").getByRole("button",{name:ar?"تراجع":"Undo",exact:true});
    /** Two formulas for one cell. Gives the one that lost. */
    const clash=async(at:string,his:string,hers:string)=>{
      server.offline("bob");
      await bob.locator('output[data-state="offline"]').waitFor();
      await put(bob,at,his);
      await page.waitForTimeout(5);
      await put(page,at,hers);
      await saved(page);
      server.online("bob");
      await bob.evaluate(()=>window.dispatchEvent(new Event("online")));
      await saved(bob);
      await contested(page,at).waitFor();
      return await cell(page,at).textContent()===his?hers:his;
    };
    /** The next decision is answered when the test says so: by the room, or with this refusal. */
    const hold=(status:number)=>page.evaluate(status=>{
      const real=globalThis.fetch, state=globalThis as any;
      state.answer=null;
      globalThis.fetch=async(...request)=>{
        if(!String(request[0]).endsWith("/settle")) return real(...request);
        globalThis.fetch=real;
        const answer=status?Response.json({error:"changed"},{status}):await real(...request);
        await new Promise<void>(go=>{ state.answer=go; });
        return answer;
      };
    },status);
    const visit=async()=>{ await anew(page,server.origin+"/"+lang+"/jadawel#live/"+id); await saved(page); };

    const before=await clash("3,8","=3+3","=4+4");
    for(const [status,at,his,hers] of [[0,"2,8","=1+1","=2+2"],[409,"5,8","=5+5","=6+6"]] as [number,string,string,string][]) {
      const other=await clash(at,his,hers);
      if(!status) {
        // The way back for an earlier one is still offered when the document is closed.
        await cell(page,"3,8").click();
        await restore.click();
        await undo.waitFor();
        await cell(bob,"3,8").getByText(before,{exact:true}).waitFor();
      }
      await saved(page);
      await cell(page,at).click();
      await hold(status);
      await restore.click();
      await answerHeld(page);
      const {rev}=store.row;
      await button(page,ar?"تسجيل الخروج":"Sign out").click();
      await button(page,ar?"بدء مستند فارغ":"Start an empty one").waitFor();
      assert.equal(await page.locator(".juice-toast").count(),0);

      // The same file again is another document, with the same cells.
      await returns(t,page,server,"alice");
      await page.locator('dialog input[type="file"]').setInputFiles(fixture("sales-en-light.xlsx"));
      await page.waitForFunction(old=>location.hash.startsWith("#live/") && !location.hash.endsWith(old),id);
      await saved(page);
      const next=server.rooms.get(/#live\/(.*)/.exec(page.url())![1]).store;
      await put(page,at,other);
      await saved(page);
      const now=JSON.stringify([next.row.rev,next.entries.length]), words=await page.locator(".live-message").textContent();
      await page.evaluate(()=>{
        const toasts:string[]=(globalThis as any).toasts=[];
        new MutationObserver(all=>{ for(const {addedNodes} of all) for(const node of addedNodes)
          if(node instanceof Element && node.classList.contains("juice-toast")) toasts.push(node.textContent!); }).observe(document.body,{childList:true,subtree:true});
      });
      await giveAnswer(page);
      await page.evaluate(()=>new Promise<void>(done=>setTimeout(done,300)));
      assert.deepEqual(await page.evaluate(()=>(globalThis as any).toasts),[]);
      assert.equal(await page.locator(".live-message").textContent(),words);
      assert.equal(await cell(page,at).textContent(),other);
      await saved(page);
      assert.equal(JSON.stringify([next.row.rev,next.entries.length]),now);

      // What the room has saved is there, and what it refused can still be decided.
      assert.equal(store.row.rev,rev);
      await visit();
      if(status) {
        await contested(page,at).waitFor();
        await cell(page,at).click();
        await restore.click();
        await undo.waitFor();
      }
      for(const p of [page,bob]) {
        await cell(p,at).getByText(other,{exact:true}).waitFor();
        await p.waitForFunction(()=>!document.querySelector(".sheet-cell-conflict"));
      }
      assert.equal(store.entries.at(-1).subject,"alice");
    }
    await well(page,bob);
  });

  for(const lang of ["en","ar"]) await t.test("a version comes back only over what it was compared with, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx")), {store,sockets}=server.rooms.get(id);
    await first.close();
    server.grant(id,"bob","editor");
    const [page,bob]=[await person("alice",lang,"nosos","#live/"+id),await person("bob",lang,"nosos","#live/"+id)];
    const before=await same(server,id,[page,bob]);
    await fields(page).first().fill("Alice wrote this");
    await same(server,id,[page,bob]);
    const history=page.getByRole("dialog",{name:ar?"سجل الإصدارات":"Version history",exact:true});
    const original=history.getByRole("button",{name:ar?/^النسخة الأولى/:/^Original/}), restore=history.getByRole("button",{name:ar?"استعادة":"Restore",exact:true});
    const newer=page.getByText(ar?"غيّر شخص آخر المستند. راجع المعاينة من جديد ثم استعد الإصدار.":"Somebody changed the document. Check the preview again, then restore.",{exact:true});
    const toastGone=()=>page.waitForFunction(()=>!document.querySelector(".juice-toast"));

    // The room has what Bob wrote, and it has not come to Alice. She is not shown it either.
    const arrive=late(sockets,"alice");
    await fields(bob).nth(1).fill("Written meanwhile");
    await saved(bob);
    const {rev}=store.row;
    await button(page,ar?"سجل الإصدارات":"Version history").click();
    await original.click();
    await restore.click();
    await newer.waitFor();
    assert.notEqual((await texts(page))[1],"Written meanwhile");
    assert.equal(store.row.rev,rev);

    // It comes while she looks at that. She has to see it first.
    arrive();
    await page.waitForFunction(()=>(document.querySelectorAll(".live-text > .live-words > textarea")[1] as HTMLTextAreaElement).value==="Written meanwhile");
    await toastGone();
    await restore.click();
    await newer.waitFor();
    assert.equal(store.row.rev,rev);
    await history.getByRole("button",{name:ar?"جنبًا إلى جنب":"Side by side",exact:true}).click();
    await history.getByRole("group",{name:ar?"الآن":"Now",exact:true}).getByText("Written meanwhile",{exact:true}).waitFor();
    await restore.click();
    await page.getByRole("status").getByText(ar?"استُعيد الإصدار":"Version restored",{exact:true}).waitFor();
    assert.deepEqual(await same(server,id,[page,bob]),before);
    assert.equal(store.row.rev,rev+1);
    await well(page,bob);
  });

  for(const lang of ["en","ar"]) await t.test("a version that is saved late is not about the document that is open by then, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx")), {store}=server.rooms.get(id);
    await first.close();
    const page=await person("alice",lang,"nosos","#live/"+id);
    const [before]=await same(server,id,[page]);
    await fields(page).first().fill("Alice wrote this");
    await same(server,id,[page]);
    const history=page.getByRole("dialog",{name:ar?"سجل الإصدارات":"Version history",exact:true});
    const visit=async()=>{ await anew(page,server.origin+"/"+lang+"/nosos#live/"+id); await saved(page); };
    for(const act of ["name","restore"]) {
      if(act==="restore") await visit();
      await button(page,ar?"سجل الإصدارات":"Version history").click();
      if(act==="name") {
        await history.getByLabel(ar?"اسم هذا الإصدار":"Name this version").fill("Draft");
        await holdAnswer(page,"/versions");
        await history.getByRole("button",{name:ar?"حفظ":"Save",exact:true}).click();
      } else {
        await history.getByRole("button",{name:ar?/^النسخة الأولى/:/^Original/}).click();
        await history.getByRole("button",{name:ar?"استعادة":"Restore",exact:true}).waitFor();
        await holdAnswer(page,"/restore");
        await history.getByRole("button",{name:ar?"استعادة":"Restore",exact:true}).click();
      }
      await answerHeld(page);
      await page.keyboard.press("Escape");
      await history.waitFor({state:"detached"});
      await saved(page);
      await button(page,ar?"تسجيل الخروج":"Sign out").click();
      await button(page,ar?"بدء مستند فارغ":"Start an empty one").waitFor();
      await returns(t,page,server,"alice");
      await page.locator('dialog input[type="file"]').setInputFiles(fixture("Loom Yard.docx"));
      await page.waitForFunction(old=>location.hash.startsWith("#live/") && !location.hash.endsWith(old),id);
      await saved(page);
      const other=/#live\/(.*)/.exec(page.url())![1], next=server.rooms.get(other).store, now=await same(server,other,[page]);
      // Her window for the versions of this one stays as it is.
      await button(page,ar?"سجل الإصدارات":"Version history").click();
      await history.getByRole("button",{name:ar?/^النسخة الأولى/:/^Original/}).waitFor();
      await page.evaluate(()=>{
        const toasts:string[]=(globalThis as any).toasts=[];
        new MutationObserver(all=>{ for(const {addedNodes} of all) for(const node of addedNodes)
          if(node instanceof Element && node.classList.contains("juice-toast")) toasts.push(node.textContent!); }).observe(document.body,{childList:true,subtree:true});
      });
      await giveAnswer(page);
      await page.evaluate(()=>new Promise<void>(done=>setTimeout(done,300)));
      assert.deepEqual(await page.evaluate(()=>(globalThis as any).toasts),[]);
      assert.ok(await history.isVisible());
      assert.deepEqual([next.row.rev,next.entries.length,next.versionRows.filter((v:any)=>v.label).length],[0,0,0]);
      assert.deepEqual(await same(server,other,[page]),now);
      // It was saved where it belongs.
      if(act==="name") assert.deepEqual(store.versionRows.filter((v:any)=>v.label).map(({label}:any)=>label),["Draft"]);
      else assert.equal(server.stored(id).list().find(({kind}:any)=>kind==="paragraph").text,before);
      await page.keyboard.press("Escape");
      await history.waitFor({state:"detached"});
    }
    await visit();
    assert.equal((await same(server,id,[page]))[0],before);
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("only the very change that put a formula back is undone, in "+lang,{timeout:360000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store,sockets,room}=server.rooms.get(id);
    await first.close();
    server.grant(id,"bob","editor");
    const [page,bob]=[await person("alice",lang,"jadawel","#live/"+id),await person("bob",lang,"jadawel","#live/"+id)];
    await saved(page); await saved(bob);
    const cell=(p:Page,at:string)=>p.locator('[data-cell="'+at+'"]');
    const put=async(p:Page,at:string,text:string)=>{ await cell(p,at).click(); await p.keyboard.type(text); await p.keyboard.press("Enter"); };
    const reads=(p:Page,at:string,text:string)=>cell(p,at).getByText(text,{exact:true}).waitFor();
    const contested=(p:Page,at:string)=>cell(p,at).and(p.locator(".sheet-cell-conflict"));
    const undo=page.locator(".juice-toast").getByRole("button",{name:ar?"تراجع":"Undo",exact:true}), said=(en:string,arabic:string)=>page.locator(".juice-toast").getByText(ar?arabic:en,{exact:true});
    const pending=said("Undoing as soon as the change is here…","سيتم التراجع فور وصول التغيير…"), refused=said("This cell was changed meanwhile. Nothing was undone.","تغيّرت هذه الخلية في هذه الأثناء. لم يُتراجع عن شيء.");
    const back=async(name:string)=>{ server.online(name); await (name==="bob"?bob:page).evaluate(()=>window.dispatchEvent(new Event("online"))); await saved(name==="bob"?bob:page); };
    /** Two formulas for one cell, and Alice puts the one back that lost. With `held` nothing of the
        room gets to her after that, until what this gives is called. */
    const restored=async(at:string,his:string,hers:string,held:boolean)=>{
      server.offline("bob");
      await bob.locator('output[data-state="offline"]').waitFor();
      await put(bob,at,his);
      await page.waitForTimeout(5);
      await put(page,at,hers);
      await saved(page);
      await back("bob");
      await contested(page,at).waitFor();
      await saved(page);
      const won=(await cell(page,at).textContent())!, lost=won===his?hers:his;
      await cell(page,at).click();
      const arrive=held?late(sockets,"alice"):()=>{};
      await page.getByRole("button",{name:ar?"استعادة الصيغة الأخرى":"Restore other formula",exact:true}).click();
      await said("Other formula restored","استُعيدت الصيغة الأخرى").waitFor();
      await reads(bob,at,lost);
      if(held) assert.equal(await cell(page,at).textContent(),won); else { await reads(page,at,lost); await saved(page); }
      return {won,lost,arrive};
    };
    const both=async(at:string,text:string)=>{ for(const p of [page,bob]) { await reads(p,at,text); await saved(p); } };

    // Nobody has written there. The room undoes it at once, and it is shown when that is here.
    {
      const {won,arrive}=await restored("2,8","=1+1","=2+2",true), {rev}=store.row;
      await undo.click();
      await pending.waitFor();
      assert.equal(await undo.getAttribute("aria-disabled"),"true");
      await reads(bob,"2,8",won);
      assert.equal(store.row.rev,rev+1);
      arrive();
      await both("2,8",won);
      await t.waitFor(async()=>assert.equal(await undo.count(),0));
    }
    // Before it is here Alice writes a third formula, and then the same one again herself.
    {
      const {lost,arrive}=await restored("3,8","=3+3","=4+4",true), {rev}=store.row;
      await put(page,"3,8","=9+9");
      await put(page,"3,8",lost);
      await undo.click();
      await refused.waitFor();
      arrive();
      await saved(page);
      await t.waitFor(()=>assert.equal(store.row.rev,rev+2));
      await both("3,8",lost);
      await page.waitForTimeout(300);
      assert.equal(store.row.rev,rev+2);
    }
    // It is here, and what Bob writes after it is not. Alice goes on in another cell.
    for(const [at,his,hers,again] of [["4,8","=5+5","=6+6",false],["5,8","=7+7","=8+8",true]] as [string,string,string,boolean][]) {
      const {lost}=await restored(at,his,hers,false), arrive=late(sockets,"alice");
      await put(bob,at,"=9+9");
      if(again) await put(bob,at,lost);
      await saved(bob);
      await put(page,at.replace("8","9"),"beside it");
      await reads(bob,at.replace("8","9"),"beside it");
      const {rev}=store.row;
      await undo.click();
      await refused.waitFor();
      assert.equal(store.row.rev,rev);
      arrive();
      await both(at,again?lost:"=9+9");
    }
    // Alice writes there while it is being undone, and the room has gone far ahead of her clock.
    {
      const {won}=await restored("6,8","=1+2","=2+3",false), arrive=late(sockets,"alice");
      for(const text of ["a","b","c"]) await put(bob,"6,9",text);
      await saved(bob);
      await undo.click();
      await pending.waitFor();
      await reads(bob,"6,8",won);
      await put(page,"6,8","=7+8");
      arrive();
      await both("6,8","=7+8");
      for(const p of [page,bob]) await t.waitFor(async()=>assert.equal(await contested(p,"6,8").count(),0));
    }
    // It cannot be asked without a connection. After that Alice begins at a newer copy, in which only
    // another cell has changed.
    {
      const {won}=await restored("7,8","=3+4","=4+5",false);
      server.offline("alice");
      await page.locator('output[data-state="offline"]').waitFor();
      await put(bob,"7,9","beside it");
      await saved(bob);
      await undo.click();
      await said("That did not work. Try again.","تعذّر إكمال الطلب. أعد المحاولة.").waitFor();
      await room.save(store.row);
      const {since}=store, {rev}=store.row;
      assert.equal(store.row.checkpoint.rev,rev);
      store.since=(from:number,limit:number)=>limit===501?Array(501):since.call(store,from,limit);
      await back("alice");
      store.since=since;
      await reads(page,"7,9","beside it");
      await undo.click();
      await both("7,8",won);
      assert.equal(store.row.rev,rev+1);
      await t.waitFor(async()=>assert.equal(await undo.count(),0));
    }
    // The same, but her connection ends before the undoing gets to her. She begins again at a newer
    // copy, which has it in one piece with the rest, so nobody tells her that it came. What she wrote
    // is still newer, also if she emptied the cell, and also if the answer to her got lost.
    for(const [row,text,answered] of [[10,"=7+9",true],[11,null,true],[12,"=7+9",false],[13,null,false]] as [number,string|null,boolean][]) {
      const at=row+",8", {won}=await restored(at,"=1+"+row,"=2+"+row,false), {rev}=store.row;
      // Nothing of the room gets to her on this connection any more.
      late(sockets,"alice");
      for(const text of ["a","b","c"]) await put(bob,row+",9",text);
      await saved(bob);
      if(!answered) await page.route("**/settle",async route=>{ await route.fetch(); await route.abort(); },{times:1});
      await undo.click();
      await (answered?pending:said("That did not work. Try again.","تعذّر إكمال الطلب. أعد المحاولة.")).waitFor();
      await reads(bob,at,won);
      if(text===null) { await cell(page,at).click(); await page.keyboard.press("Delete"); } else await put(page,at,text);
      // To try it again is not offered over something newer.
      if(!answered) await t.waitFor(async()=>assert.equal(await undo.count(),0),{timeout:5000});
      // The room has it, and the undoing has won: its clock is far ahead.
      await t.waitFor(()=>assert.equal(store.row.rev,rev+5),{timeout:20000});
      await reads(bob,at,won);
      server.offline("alice");
      await page.locator('output[data-state="offline"]').waitFor();
      await room.save(store.row);
      const {since}=store;
      store.since=(from:number,limit:number)=>limit===501?Array(501):since.call(store,from,limit);
      try { await back("alice"); } finally { store.since=since; }
      for(const p of [page,bob]) await t.waitFor(async()=>assert.equal(await cell(p,at).textContent(),text??""),{timeout:20000});
      for(const p of [page,bob]) { await saved(p); await t.waitFor(async()=>assert.equal(await contested(p,at).count(),0),{timeout:20000}); }
      // It was put there once more, and nothing was undone a second time.
      assert.equal(store.row.rev,rev+6);
      await t.waitFor(async()=>assert.equal(await undo.count(),0),{timeout:20000});
    }
    // She writes there while the undoing is asked for, and that fails afterwards. What she wrote is
    // newer, so nobody offers her to try again.
    {
      await restored("9,8","=1+9","=2+9",false);
      const {rev}=store.row;
      let fail!:()=>void, go!:()=>void, asked=0;
      const failing=new Promise<void>(resolve=>fail=resolve), going=new Promise<void>(resolve=>go=resolve);
      await page.route("**/settle",async route=>{
        if(!asked++) { await failing; return route.abort(); }
        await going;
        await route.continue();
      });
      await undo.click();
      await pending.waitFor();
      await put(page,"9,8","=7+9");
      await t.waitFor(()=>assert.equal(store.row.rev,rev+1));
      fail();
      await pending.waitFor({state:"detached"});
      await page.waitForTimeout(300);
      assert.deepEqual([await undo.count(),await said("That did not work. Try again.","تعذّر إكمال الطلب. أعد المحاولة.").count()],[0,0]);
      go();
      await both("9,8","=7+9");
      assert.equal(store.row.rev,rev+1);
      await page.unroute("**/settle");
    }
    // An older server does not say how to undo it. Then it is not offered.
    {
      await page.route("**/settle",async route=>{
        const answer=await route.fetch(), {undo:_,...older}=await answer.json();
        await route.fulfill({response:answer,json:older});
      },{times:1});
      const {lost}=await restored("8,8","=5+6","=6+7",false);
      assert.equal(await undo.count(),0);
      await both("8,8",lost);
    }
    await well(page,bob);
  });

  /** The notice about a change that the room refused for good, and what it offers. */
  const refusal=(page:Page,ar:boolean)=>{
    const box=page.getByRole("region",{name:ar?"تغييرات لم تُطبَّق":"Changes that were not applied",exact:true}), press=(en:string,arabic:string)=>box.getByRole("button",{name:ar?arabic:en,exact:true});
    return {box,copy:press("Copy my formula","نسخ صيغتي"),review:press("Review my clear","مراجعة إفراغي للخلية"),retry:press("Try again","إعادة المحاولة"),dismiss:press("Dismiss","تجاهل"),
      says:(cell:string,size:""|"text"|"clear"="")=>box.getByText((ar?"لم يُطبَّق تغييرك في "+cell+". ":"Your change to "+cell+" was not applied. ")+{
        "":ar?"أُبقيت القيمة المشتركة.":"The shared value was kept.",
        text:ar?"قد يكون التغيير أطول من اللازم، أو قد يكون المستند ممتلئًا. أُبقيت القيمة المشتركة. انسخ تغييرك واكتبه من جديد بصيغة أقصر، أو أفسح مجالًا في المستند ثم أعد المحاولة.":
          "The change may be too long, or the document may be full. The shared value was kept. Copy your change and write it again in a shorter form, or make room in the document and try again.",
        clear:ar?"قد يكون المستند ممتلئًا. أُبقيت القيمة المشتركة. أفسح مجالًا فيه ثم أعد المحاولة.":"The document may be full. The shared value was kept. Make room in it, then try again."}[size],{exact:true}).waitFor({timeout:40000})};
  };
  for(const lang of ["en","ar"]) await t.test("what was written over an undoing outlasts a reload and a full room, in "+lang,{timeout:540000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store,sockets,room}=server.rooms.get(id);
    await first.close();
    // An owner never waits for a place among those who edit, and an editor does.
    for(const name of ["dave","bob"]) server.grant(id,name,"editor");
    const [page,bob]=[await person("dave",lang,"jadawel","#live/"+id),await person("bob",lang,"jadawel","#live/"+id)];
    await saved(page); await saved(bob);
    const cell=(p:Page,at:string)=>p.locator('[data-cell="'+at+'"]');
    const put=async(p:Page,at:string,text:string|null)=>{
      await cell(p,at).click();
      if(text===null) return p.keyboard.press("Delete");
      await p.keyboard.type(text);
      await p.keyboard.press("Enter");
    };
    const reads=(p:Page,at:string,text:string)=>cell(p,at).getByText(text,{exact:true}).waitFor();
    const has=(p:Page,at:string,text:string)=>t.waitFor(async()=>assert.equal(await cell(p,at).textContent(),text),{timeout:20000});
    const undo=page.locator(".juice-toast").getByRole("button",{name:ar?"تراجع":"Undo",exact:true}), pending=page.locator(".juice-toast").getByText(ar?"سيتم التراجع فور وصول التغيير…":"Undoing as soon as the change is here…",{exact:true});
    const online=(name:string,p:Page)=>{ server.online(name); return p.evaluate(()=>{ window.dispatchEvent(new Event("online")); }); };
    /** Dave puts back the formula that lost, and takes that back. Nothing of the room has got to him
        since before the first of the two, and its clock is far ahead of his. With `stalled` the answer
        to the second one does not get to him either, and nothing ends that. */
    const undone=async(row:number,stalled=false)=>{
      const at=row+",8", his="=1+"+row, hers="=2+"+row;
      server.offline("bob");
      await bob.locator('output[data-state="offline"]').waitFor();
      await put(bob,at,his);
      await page.waitForTimeout(5);
      await put(page,at,hers);
      await saved(page);
      await online("bob",bob);
      await saved(bob);
      await cell(page,at).and(page.locator(".sheet-cell-conflict")).waitFor();
      await saved(page);
      const won=(await cell(page,at).textContent())!;
      await cell(page,at).click();
      const arrive=late(sockets,"dave");
      await page.getByRole("button",{name:ar?"استعادة الصيغة الأخرى":"Restore other formula",exact:true}).click();
      await undo.waitFor();
      await reads(bob,at,won===his?hers:his);
      for(const text of ["a","b","c"]) await put(bob,row+",9",text);
      await saved(bob);
      if(stalled) await holdAnswer(page,"/settle");
      await undo.click();
      await (stalled?answerHeld(page):pending.waitFor());
      await reads(bob,at,won);
      assert.equal(await cell(page,at).textContent(),won);
      return {at,won,rev:store.row.rev,arrive};
    };
    /** Everybody has it, once, and nothing is left on the device. */
    const settled=async(at:string,text:string,rev:number)=>{
      for(const p of [page,bob]) { await has(p,at,text); await saved(p); }
      await t.waitFor(()=>assert.equal(store.row.rev,rev),{timeout:20000});
      await t.waitFor(async()=>assert.deepEqual(await kept(page),[]),{timeout:20000});
      await page.waitForTimeout(600);
      assert.equal(store.row.rev,rev);
      for(const p of [page,bob]) assert.equal(await cell(p,at).textContent(),text);
      assert.equal(await undo.count(),0);
    };

    // The room has taken it and Dave has not heard so. It lost to the undoing, and the page is loaded
    // again at a copy that has all of it in one piece. In the last case Bob has written there since.
    for(const [row,text,newer] of [[2,null,null],[3,"=7+9",null],[4,null,"=9+9"]] as [number,string|null,string|null][]) {
      const {at,won,rev}=await undone(row);
      await put(page,at,text);
      await t.waitFor(()=>assert.equal(store.row.rev,rev+1),{timeout:20000});
      await reads(bob,at,won);
      assert.equal((await kept(page)).length,1);
      if(newer) { await put(bob,at,newer); await saved(bob); }
      await room.save(store.row);
      assert.equal(store.row.checkpoint.rev,store.row.rev);
      await page.reload();
      // His is newer. Dave is told that, and nothing is saved over his head.
      if(newer) { await refusal(page,ar).says("I"+(row+1)); assert.equal((await kept(page)).length,1); await refusal(page,ar).dismiss.click(); }
      await settled(at,newer??text??"",rev+2);
    }

    // The answer to the undoing does not come. The connection ends, and Dave begins again at a copy that
    // has the undoing and what he wrote, which is only confirmed then. He is not told that it is saved
    // before it is there.
    for(const [row,text] of [[8,null],[9,"=7+9"]] as [number,string|null][]) {
      const {at,won,rev}=await undone(row,true);
      await put(page,at,text);
      await t.waitFor(()=>assert.equal(store.row.rev,rev+1),{timeout:20000});
      await reads(bob,at,won);
      server.offline("dave");
      await page.locator('output[data-state="offline"]').waitFor();
      await room.save(store.row);
      const {since}=store;
      store.since=(from:number,limit:number)=>limit===501?Array(501):since.call(store,from,limit);
      try {
        await online("dave",page);
        await saved(page);
        assert.equal(store.row.rev,rev+2);
      } finally { store.since=since; }
      await settled(at,text??"",rev+2);
      // The old answer says nothing new, and nothing is undone by it.
      await giveAnswer(page);
      await page.waitForTimeout(300);
      assert.equal(store.row.rev,rev+2);
      assert.equal(await cell(page,at).textContent(),text??"");
      assert.deepEqual([await undo.count(),await pending.count()],[0,0]);
    }

    // Bob has seen the undoing and writes there, also what it had already. Dave hears of all that only
    // after he has written much more beside it, and his own words do not go over Bob's.
    for(const [row,same] of [[10,false],[11,true]] as [number,boolean][]) {
      const {at,won,rev,arrive}=await undone(row), more=6;
      await put(page,at,null);
      await t.waitFor(()=>assert.equal(store.row.rev,rev+1),{timeout:20000});
      await put(bob,at,"=9+9");
      if(same) await put(bob,at,won);
      await saved(bob);
      for(let i=0;i<more;i++) await put(page,row+",7","n"+i);
      const all=rev+1+(same?2:1)+more;
      await t.waitFor(()=>assert.equal(store.row.rev,all),{timeout:20000});
      assert.equal(await cell(page,at).textContent(),"");
      arrive();
      await refusal(page,ar).says("I"+(row+1));
      await refusal(page,ar).dismiss.click();
      await settled(at,same?won:"=9+9",all);
    }

    // The room has put it on top, and neither the answer nor that change gets to Dave. He cannot sign out
    // then. The page is loaded again and gets an older copy first. He writes before the rest is here, and
    // that loses to what was put on top. It is his own, so the last of his words counts, however often
    // this happens.
    for(const [row,...words] of [[12,"=7+9","=8+8"],[13,"=7+9",null,"=9+8"]] as [number,...(string|null)[]][]) {
      const {at,won,rev,arrive}=await undone(row);
      let come=arrive, last=rev;
      for(const [n,text] of words.entries()) {
        await put(page,at,text);
        await t.waitFor(async()=>assert.equal((await kept(page)).length,n+1),{timeout:20000});
        if(n===words.length-1) break;
        let held=false;
        await page.route("**/settle",async route=>{
          if(!held) { held=true; late(sockets,"dave"); }
          await route.fetch().catch(()=>{});
          await route.abort().catch(()=>{});
        });
        come();
        last+=2;
        await t.waitFor(()=>assert.equal(store.row.rev,last),{timeout:20000});
        await has(bob,at,text??"");
        await button(page,ar?"تسجيل الخروج":"Sign out").click();
        await page.locator(".live-message").filter({hasText:ar?"لم يكتمل حفظ المستند بعد.":"The document is not fully saved yet."}).waitFor();
        assert.deepEqual([await cell(page,at).textContent(),(await kept(page)).length],[n?words[n-1]??"":won,n+1]);
        // The next connection gets the copy, and what came after it when the test says so.
        const say=room.say.bind(room), copied=new Promise<()=>void>(resolve=>{
          room.say=(socket:any,kind:string,...rest:any[])=>{
            say(socket,kind,...rest);
            if(kind!=="snapshot" || socket.who!=="dave") return;
            delete room.say;
            resolve(late(sockets,"dave"));
          };
        });
        assert.ok(store.row.checkpoint.rev<=rev);
        await page.reload();
        come=await copied;
        await page.unroute("**/settle");
        await cell(page,at).waitFor();
        assert.equal(store.row.rev,last);
      }
      come();
      await settled(at,words.at(-1)??"",last+2);
    }

    // All places are taken when Dave comes back. He watches until there is one. What he wrote waits on
    // the device, or has lost in the room already.
    for(const [row,text,taken] of [[5,null,false],[6,"=7+9",false],[7,null,true]] as [number,string|null,boolean][]) {
      const {at,won,rev}=await undone(row);
      if(taken) {
        await put(page,at,text);
        await t.waitFor(()=>assert.equal(store.row.rev,rev+1),{timeout:20000});
      }
      server.offline("dave");
      await page.locator('output[data-state="offline"]').waitFor();
      if(!taken) await put(page,at,text);
      await t.waitFor(async()=>assert.equal((await kept(page)).length,1),{timeout:20000});
      const like=[...sockets].find((end:any)=>end.who==="bob").deserializeAttachment();
      const seats=Array.from({length:99},()=>{
        let held={...like,session:crypto.randomUUID(),heard:0,at:undefined};
        const end:any={who:"seat",ws:{terminate(){},close(){}},send(){},close(){ sockets.delete(end); },
          serializeAttachment(value:any){ held=structuredClone(value); },deserializeAttachment:()=>structuredClone(held)};
        sockets.add(end);
        return end;
      });
      await online("dave",page);
      await page.locator(".live-message").filter({hasText:ar?"يحرّر ١٠٠ شخص الآن.":"100 people are editing."}).waitFor();
      // He sees the undoing by now. That settles nothing.
      await has(page,at,won);
      await page.waitForTimeout(600);
      assert.equal((await kept(page)).length,1);
      assert.equal(store.row.rev,rev+(taken?1:0));
      for(const end of seats) { sockets.delete(end); end.close(); }
      await room.left(seats[0]);
      await settled(at,text??"",rev+2);
    }
    await well(page,bob);
  });

  for(const lang of ["en","ar"]) await t.test("what the room does not put over an undoing is never lost without a word, in "+lang,{timeout:1200000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store,sockets,room}=server.rooms.get(id);
    await first.close();
    for(const name of ["dave","erin","bob"]) server.grant(id,name,"editor");
    const [page,bob]=[await person("dave",lang,"jadawel","#live/"+id),await person("bob",lang,"jadawel","#live/"+id)];
    await saved(page); await saved(bob);
    const cell=(p:Page,at:string)=>p.locator('[data-cell="'+at+'"]');
    const put=async(p:Page,at:string,text:string|null)=>{
      await cell(p,at).click();
      if(text===null) return p.keyboard.press("Delete");
      await p.keyboard.type(text);
      await p.keyboard.press("Enter");
    };
    const reads=(p:Page,at:string,text:string)=>cell(p,at).getByText(text,{exact:true}).waitFor();
    const has=(p:Page,at:string,text:string)=>t.waitFor(async()=>assert.equal(await cell(p,at).textContent(),text),{timeout:20000});
    const undo=page.locator(".juice-toast").getByRole("button",{name:ar?"تراجع":"Undo",exact:true}), pending=page.locator(".juice-toast").getByText(ar?"سيتم التراجع فور وصول التغيير…":"Undoing as soon as the change is here…",{exact:true});
    const online=(name:string,p:Page)=>{ server.online(name); return p.evaluate(()=>{ window.dispatchEvent(new Event("online")); }); };
    /** Dave puts back the formula that lost, and takes that back. Nothing of the room has got to him
        since before the first of the two, and its clock is far ahead of his. */
    const undone=async(row:number)=>{
      const at=row+",8", his="=1+"+row, hers="=2+"+row;
      server.offline("bob");
      await bob.locator('output[data-state="offline"]').waitFor();
      await put(bob,at,his);
      await page.waitForTimeout(5);
      await put(page,at,hers);
      await saved(page);
      await online("bob",bob);
      await saved(bob);
      await cell(page,at).and(page.locator(".sheet-cell-conflict")).waitFor();
      await saved(page);
      const won=(await cell(page,at).textContent())!;
      await cell(page,at).click();
      const arrive=late(sockets,"dave");
      await page.getByRole("button",{name:ar?"استعادة الصيغة الأخرى":"Restore other formula",exact:true}).click();
      await undo.waitFor();
      await reads(bob,at,won===his?hers:his);
      for(const text of ["a","b","c"]) await put(bob,row+",9",text);
      await saved(bob);
      await undo.click();
      await pending.waitFor();
      await reads(bob,at,won);
      assert.equal(await cell(page,at).textContent(),won);
      return {at,won,rev:store.row.rev,arrive};
    };
    /** Everybody has it, once, and nothing is left on the device. */
    const settled=async(at:string,text:string,rev:number)=>{
      for(const p of [page,bob]) { await has(p,at,text); await saved(p); }
      await t.waitFor(()=>assert.equal(store.row.rev,rev),{timeout:20000});
      await t.waitFor(async()=>assert.deepEqual(await kept(page),[]),{timeout:20000});
      await page.waitForTimeout(600);
      assert.equal(store.row.rev,rev);
      for(const p of [page,bob]) assert.equal(await cell(p,at).textContent(),text);
      assert.equal(await undo.count(),0);
    };

    const {box,copy,review,retry,dismiss,says}=refusal(page,ar), local=()=>page.locator('output[data-state="local"]').waitFor();
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    if(engine===chromium) await page.context().grantPermissions(["clipboard-read","clipboard-write"]);
    let visits=0;
    const visit=()=>page.goto(server.origin+"/"+lang+"/jadawel?"+(++visits)+"#live/"+id);

    // A second tab finds the formula on the device and has the room put it back, while nothing of the
    // room gets to the first one. What is written there then is newer, and says what it goes over.
    for(const [row,text] of [[2,null],[3,"=8+8"]] as [number,string|null][]) {
      const {at,won,rev,arrive}=await undone(row);
      await put(page,at,"=7+9");
      await t.waitFor(()=>assert.equal(store.row.rev,rev+1),{timeout:20000});
      await reads(bob,at,won);
      const second=await page.context().newPage();
      second.setDefaultTimeout(15000);
      await second.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
      await has(second,at,"=7+9");
      await saved(second);
      await has(bob,at,"=7+9");
      assert.equal(store.row.rev,rev+2);
      await put(page,at,text);
      await t.waitFor(()=>assert.equal(store.row.rev,rev+3),{timeout:20000});
      arrive();
      await settled(at,text??"",rev+4);
      await has(second,at,text??"");
      assert.deepEqual([await box.count(),await refusal(second,ar).box.count()],[0,0]);
      await second.close();
    }

    // The other way round: the second tab asks for the older value, and that gets to the room only after
    // something newer was written in the first one. It has been put back by then, or the first tab is
    // gone before that, or the older request never gets there at all. The newer one stays every time.
    for(const [row,how,text] of [[10,"late",null],[11,"late","=8+8"],[12,"away",null],[13,"away","=8+8"],[14,"lost",null],
      // The same formula that the undoing has put back is a choice like any other.
      [16,"late","same"],[17,"away","same"],[18,"lost","same"]] as [number,string,string|null][]) {
      const {at,won,rev,arrive}=await undone(row), newest=text==="same"?won:text??"";
      await put(page,at,"=7+9");
      await t.waitFor(()=>assert.equal(store.row.rev,rev+1),{timeout:20000});
      const second=await page.context().newPage(), asked=Promise.withResolvers<void>(), gate=Promise.withResolvers<void>();
      second.setDefaultTimeout(15000);
      // Only the test decides how long the request is on its way.
      await second.addInitScript(()=>{ AbortSignal.timeout=()=>new AbortController().signal; });
      let first=true;
      await second.route("**/settle",async route=>{
        if(!first) return route.continue();
        first=false;
        asked.resolve();
        await gate.promise;
        await (how==="lost"?route.abort():route.continue());
      });
      await second.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
      await asked.promise;
      await put(page,at,text===null?null:newest);
      await t.waitFor(()=>assert.equal(store.row.rev,rev+2),{timeout:20000});
      await reads(bob,at,won);
      if(how==="late") {
        arrive();
        await settled(at,newest,rev+3);
      } else await page.goto("about:blank");
      gate.resolve();
      // With the first tab gone the older value is put back before it, and never without it.
      const made=rev+(how==="away"?4:3);
      await t.waitFor(()=>assert.equal(store.row.rev,made),{timeout:40000});
      for(const p of [second,bob]) { await has(p,at,newest); await saved(p); }
      await second.waitForTimeout(600);
      for(const p of [second,bob]) assert.equal(await cell(p,at).textContent(),newest);
      assert.deepEqual([store.row.rev,await refusal(second,ar).box.count()],[made,0]);
      // The first tab comes back with what it had not heard of, and nothing is written twice.
      if(how!=="late") await visit();
      await settled(at,newest,made);
      // Whoever sees that and writes there anew is not held back by any of it.
      await put(second,at,"=6+6");
      await settled(at,"=6+6",made+1);
      await has(second,at,"=6+6");
      await saved(second);
      assert.deepEqual([await box.count(),await refusal(second,ar).box.count()],[0,0]);
      await second.close();
    }

    // Dave sees his undoing already, and writes once more what it has put back. That shows nothing new, but
    // it is newer than what the room was asked for before, and that gets there only now.
    {
      const {at,won,rev,arrive}=await undone(19), asked=Promise.withResolvers<void>(), gate=Promise.withResolvers<void>();
      await put(page,at,"=7+9");
      await t.waitFor(()=>assert.equal(store.row.rev,rev+1),{timeout:20000});
      let first=true;
      await page.route("**/settle",async route=>{
        if(!first) return route.continue();
        first=false;
        asked.resolve();
        await gate.promise;
        await route.continue();
      });
      arrive();
      await asked.promise;
      await has(page,at,won);
      await put(page,at,won);
      await t.waitFor(()=>assert.equal(store.row.rev,rev+2),{timeout:20000});
      gate.resolve();
      await settled(at,won,rev+2);
      await page.unroute("**/settle");
      assert.equal(await box.count(),0);
    }

    // The first tab is gone before it hears that the room has its newest value. The second one goes on with
    // that, there is no room for it, and Dave dismisses it. Then there is room, and nobody asks any more.
    for(const [row,text] of [[20,"=8+8"],[21,null]] as [number,string|null][]) {
      const {at,won,rev}=await undone(row), second=await page.context().newPage(), other=refusal(second,ar);
      await put(page,at,"=7+9");
      await t.waitFor(()=>assert.equal(store.row.rev,rev+1),{timeout:20000});
      second.setDefaultTimeout(15000);
      let full=false;
      const asked=Promise.withResolvers<void>();
      await second.route("**/settle",route=>{ asked.resolve(); return route.fulfill(full?{status:413,json:{error:"limit",rev:store.row.rev}}:{status:503,json:{}}); });
      await second.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
      await asked.promise;
      await put(page,at,text);
      await t.waitFor(()=>assert.equal(store.row.rev,rev+2),{timeout:20000});
      await t.waitFor(async()=>assert.equal((await kept(page)).length,2),{timeout:20000});
      await page.goto("about:blank");
      full=true;
      await other.says("I"+(row+1),text===null?"clear":"text");
      if(text!==null) assert.ok(await other.box.getByText(text,{exact:true}).isVisible());
      await other.dismiss.click();
      await saved(second);
      await t.waitFor(async()=>assert.deepEqual(await kept(second),[]),{timeout:20000});
      await second.close();

      let settles=0;
      await page.route("**/settle",route=>{ settles++; return route.continue(); });
      await visit();
      await saved(page);
      await page.waitForTimeout(1000);
      assert.deepEqual([settles,store.row.rev,await kept(page),await box.count()],[0,rev+2,[],0]);
      for(const p of [page,bob]) await has(p,at,won);
      await page.unroute("**/settle");
    }

    // Bob has written there what Dave wanted to have. Nothing is wrong then.
    {
      const {at,rev,arrive}=await undone(4);
      await put(page,at,"=7+9");
      await t.waitFor(()=>assert.equal(store.row.rev,rev+1),{timeout:20000});
      await put(bob,at,"=7+9");
      await saved(bob);
      arrive();
      await settled(at,"=7+9",rev+2);
      assert.equal(await box.count(),0);
    }

    // It was put back and the answer got lost. What Dave writes after that is more than the room is told
    // the numbers of, so it cannot know any more that this was his own.
    {
      const {at,rev,arrive}=await undone(5);
      await put(page,at,"=7+1");
      await t.waitFor(()=>assert.equal(store.row.rev,rev+1),{timeout:20000});
      let come!:()=>void, lost=false;
      await page.route("**/settle",async route=>{
        if(!lost) {
          lost=true;
          come=late(sockets,"dave");
          // The clock of the room is ahead of all that Dave writes next.
          for(let i=0;i<25;i++) await put(bob,"5,9","n"+i);
          await saved(bob);
          await route.fetch();
        }
        await route.abort();
      });
      arrive();
      await has(bob,at,"=7+1");
      assert.equal(store.row.rev,rev+27);
      for(let i=0;i<17;i++) await put(page,at,"=8+"+i);
      await t.waitFor(()=>assert.equal(store.row.rev,rev+44),{timeout:20000});
      await page.unroute("**/settle");
      come();
      await says("I6");
      await local();
      assert.ok(await box.getByText("=8+16",{exact:true}).isVisible());
      for(const p of [page,bob]) await has(p,at,"=7+1");
      assert.equal(store.row.rev,rev+44);
      // To write it once more is enough. That is a change like any other, and settles it.
      await put(page,at,"=8+16");
      await settled(at,"=8+16",rev+45);
      assert.equal(await box.count(),0);
    }

    // Bob is newer. His value stays, and Dave is told. It is still there after a reload, for nobody else,
    // and keeps nobody from signing out.
    for(const [row,text] of [[6,null],[7,"=7+9"]] as [number,string|null][]) {
      const {at,rev,arrive}=await undone(row), name="I"+(row+1);
      await put(page,at,text);
      await t.waitFor(()=>assert.equal(store.row.rev,rev+1),{timeout:20000});
      await put(bob,at,"=9+9");
      await saved(bob);
      arrive();
      await says(name);
      await local();
      await has(page,at,"=9+9");
      assert.deepEqual([await retry.count(),(await kept(page)).length,store.row.rev],[0,1,rev+2]);
      assert.ok(!(await kept(page))[0].includes("7+9"));
      await page.reload();
      await says(name);
      await local();

      // Erin may edit as well. She sees nothing of it, and it is not hers to lose.
      await button(page,ar?"تسجيل الخروج":"Sign out").click();
      await page.locator(".live-message").filter({hasText:ar?"سُجّل خروجك من مكتب في هذا المتصفح.":"You are signed out of Maktab in this browser."}).waitFor();
      assert.equal(await box.count(),0);
      await beCalled("erin");
      await visit();
      await saved(page);
      await has(page,at,"=9+9");
      assert.deepEqual([await box.count(),(await kept(page)).length],[0,1]);
      server.signIn("dave");
      await beCalled("dave");
      await visit();
      await says(name);

      if(text===null) {
        await cell(page,"9,0").click();
        await review.click();
        await page.waitForFunction(at=>document.querySelector('[data-cell="'+at+'"]')?.getAttribute("aria-selected")==="true",at);
      } else {
        await copy.click();
        await page.locator(".juice-toast").filter({hasText:ar?/^(تم النسخ|النص محدّد)/:/^(Copied|It is selected)/}).waitFor();
        if(engine===chromium) assert.equal(await page.evaluate(()=>navigator.clipboard.readText()),text);
      }
      await dismiss.click();
      await settled(at,"=9+9",rev+2);
      assert.equal(await box.count(),0);
      await page.reload();
      await saved(page);
      await page.waitForTimeout(600);
      assert.deepEqual([await box.count(),(await kept(page)).length,store.row.rev],[0,0,rev+2]);
    }

    // The change or the document is too large. It is not asked for ever, and not before Dave wants it: once there is room it
    // is put there, and not if Bob has written there since. A refusal that came before the room looked
    // names no revision, and is the same to Dave: neither says which of the two it is.
    for(const [row,newer,text] of [[8,false,"=7+9"],[9,true,"=7+9"],[15,false,null]] as [number,boolean,string|null][]) {
      const {at,won,rev,arrive}=await undone(row);
      let asked=0;
      await page.route("**/settle",route=>{ asked++; return route.fulfill({status:413,json:{error:"limit",...!newer && {rev:store.row.rev}}}); });
      const size=text===null?"clear":"text";
      await put(page,at,text);
      await t.waitFor(()=>assert.equal(store.row.rev,rev+1),{timeout:20000});
      arrive();
      await says("I"+(row+1),size);
      assert.deepEqual([await copy.count(),await review.count(),await retry.count()],text===null?[0,1,1]:[1,0,1]);
      await page.waitForTimeout(2000);
      assert.deepEqual([asked,store.row.rev,(await kept(page)).length],[1,rev+1,1]);
      await has(page,at,won);
      await retry.click();
      await t.waitFor(()=>assert.equal(asked,2),{timeout:20000});
      await says("I"+(row+1),size);
      if(newer) { await put(bob,at,"=9+9"); await saved(bob); await has(page,at,"=9+9"); }
      await page.unroute("**/settle");
      await retry.click();
      if(newer) {
        await says("I"+(row+1));
        assert.equal(await retry.count(),0);
        await dismiss.click();
      }
      await settled(at,newer?"=9+9":text??"",rev+2);
      assert.equal(await box.count(),0);
    }
    await well(page,bob);
  });

  /** Leaves on the device what the room has and did not put over an undoing, as an earlier visit of this
      account would have. With `refused` it said so for good, and without it nobody knows yet. */
  const plant=(page:Page,id:string,target:string,items:{cell:string,value:string|null,refused?:string,id?:string,again?:string,over?:string[]}[],how:{one?:boolean,synced?:boolean,note?:string}={})=>page.evaluate(async({id,target,items,how})=>{
    const path=performance.getEntriesByType("resource").find(e=>e.name.includes("/live-journal."))!.name;
    const {provision}=await import(path), info=await (await fetch("/v1/live/"+id+"/room")).json(), store=await provision(id,info);
    const over=items.map(item=>{
      const undo=crypto.randomUUID(), number=crypto.randomUUID();
      return {id:number,undo,target,again:crypto.randomUUID(),grant:store.generation,over:[number],...item};
    });
    // `one` if all of it was one edit.
    for(const [n,claims] of (how.one?[over]:over.map(claim=>[claim])).entries())
      await store.add({actor:info.actor,arrived:true,op:{op_id:crypto.randomUUID(),peer:77,counter:n},over:claims});
    if(how.note) await store.add({actor:info.actor,note:{id:crypto.randomUUID(),kind:"comment",text:how.note}});
    // `synced` once the server has a copy of it as well.
    while(how.synced && !(await (await fetch("/v1/live/"+id+"/recovery")).json()).branches.length) await new Promise(go=>setTimeout(go,50));
    store.close();
  },{id,target,items,how});

  for(const lang of ["en","ar"]) for(const what of ["refused","confirmed"]) await t.test("work that is "+what+" and not settled is only for its writer, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    await first.close();
    for(const name of ["dave","erin"]) server.grant(id,name,"editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), {box,copy,review,retry,dismiss}=refusal(page,ar);
    await saved(page);
    const target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id, rev=store.row.rev;
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const cells=page.locator('[data-cell="0,0"]'), show=button(page,ar?"إظهار ما كان يُكتب":"Show what was being written");
    const shut=async()=>{ await page.keyboard.press("Escape"); await page.locator("dialog.live-panel").waitFor({state:"hidden"}); }, reopen=()=>page.locator("#liveShare").click();
    const focus=()=>page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    const there=async()=>{ await cells.waitFor(); if(what==="refused") await box.waitFor(); assert.equal(await show.isVisible(),false); };
    const hidden=async()=>{ await show.waitFor(); assert.deepEqual([await cells.isVisible(),await box.isVisible()],[false,false]); };
    await plant(page,id,target,what==="refused"?[{cell:"c:6:8",value:"=7+9",refused:"size"},{cell:"c:7:8",value:null,refused:"size"}]:[{cell:"c:6:8",value:"=7+9"}]);
    // The room does not say what became of the one that nobody has refused.
    let settles=0;
    await page.route("**/settle",route=>{ settles++; return route.fulfill({status:503,json:{}}); });
    await page.reload();
    await page.locator('output[data-state="local"]').waitFor();
    await there();
    const rows=(await kept(page)).length, unsure=button(page,ar?"إظهار ما لم يُطبَّق":"Show what was not applied");

    if(what==="refused") {
      // Another account is here when the window gets the focus. The panel was open all the time, and its words
      // are gone before anybody has answered.
      await beCalled("erin");
      await holdAnswer(page,"/room");
      await focus();
      assert.deepEqual([await box.count(),await unsure.count(),await page.locator("dialog.live-panel").getByText("=7+9").count()],[0,1,0]);
      assert.ok(await cells.isVisible());
      await answerHeld(page);
      await giveAnswer(page);
      await hidden();
      await beCalled("dave");
      await focus();
      await there();
      // They are also gone as soon as nobody can see the page, and come back with their writer.
      const seen=(now:boolean)=>page.evaluate(now=>{
        Object.defineProperty(document,"hidden",{configurable:true,get:()=>!now});
        document.dispatchEvent(new Event("visibilitychange"));
      },now);
      await seen(false);
      assert.deepEqual([await box.count(),await unsure.count()],[0,1]);
      await seen(true);
      await there();
      // Without an answer only they stay hidden, until somebody asks again.
      await page.route("**/recovery/key",route=>route.fulfill({status:503,json:{}}));
      await focus();
      await unsure.click();
      await page.locator(".live-message").filter({hasText:/\S/}).waitFor();
      assert.deepEqual([await box.count(),await unsure.count(),await cells.isVisible()],[0,1,true]);
      await page.unroute("**/recovery/key");
      await unsure.click();
      await there();
      assert.equal((await kept(page)).length,rows);
    }

    // The same one opens the panel again. Without a connection nobody can tell who that is.
    await shut(); await reopen(); await there();
    await shut();
    server.offline("dave");
    await reopen();
    await hidden();
    await show.click();
    await page.locator(".live-message").filter({hasText:/\S/}).waitFor();
    await hidden();
    server.online("dave");
    await page.evaluate(()=>{ window.dispatchEvent(new Event("online")); });
    // A check only counts on the connection that it was made on.
    await page.locator('output[data-state="local"]').waitFor();
    await focus();
    await there();
    // Somebody else does, and then the writer is back.
    await shut();
    await beCalled("erin");
    await reopen();
    await hidden();
    await show.click();
    await page.locator(".live-message").filter({hasText:ar?"سجّل الدخول بالحساب الذي كتب هذا":"Sign in with the account that wrote this"}).waitFor();
    await hidden();
    await beCalled("dave");
    await focus();
    await there();
    assert.equal((await kept(page)).length,rows);
    if(what==="confirmed") return void await well(page);

    // The other one is here when something on the card is pressed. Nothing happens, and it goes.
    if(engine===chromium) {
      await page.context().grantPermissions(["clipboard-read","clipboard-write"]);
      await page.evaluate(()=>navigator.clipboard.writeText("from before"));
    }
    for(const press of [copy,review,retry.first(),dismiss.first()]) {
      await beCalled("erin");
      await press.click();
      await hidden();
      if(engine===chromium) assert.equal(await page.evaluate(()=>navigator.clipboard.readText()),"from before");
      assert.equal(await page.evaluate(()=>getSelection()!.toString().includes("7+9")),false);
      assert.deepEqual([settles,(await kept(page)).length,store.row.rev],[0,rows,rev]);
      await beCalled("dave");
      await focus();
      await there();
    }
    assert.deepEqual([await retry.count(),await dismiss.count()],[2,2]);

    // The panel was closed before the answer came. Whoever opens it next has not pressed anything.
    for(const press of [retry.first(),dismiss.first()]) {
      await holdAnswer(page,"/room");
      await press.click();
      await answerHeld(page);
      await shut();
      await giveAnswer(page);
      await reopen();
      await there();
      await page.waitForTimeout(300);
      assert.deepEqual([settles,await dismiss.count(),(await kept(page)).length],[0,2,rows]);
    }

    // Decided in another tab. The card that is still here brings nothing back.
    const second=await page.context().newPage(), other=refusal(second,ar);
    second.setDefaultTimeout(15000);
    await second.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
    await other.box.waitFor();
    await other.dismiss.first().click();
    await t.waitFor(async()=>assert.equal((await kept(page)).length,1),{timeout:20000});
    await second.close();
    await retry.first().click();
    await t.waitFor(async()=>assert.equal(await dismiss.count(),1),{timeout:20000});
    assert.deepEqual([settles,store.row.rev],[0,rev]);
    await dismiss.click();
    await saved(page);
    assert.deepEqual([await box.count(),await kept(page)],[0,[]]);
    await well(page);
  });

  for(const lang of ["en","ar"]) for(const how of ["reduced","ended","live"]) await t.test("a right that ends says how much was still open, "+how+", in "+lang,{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store,sockets}=server.rooms.get(id);
    await first.close();
    server.grant(id,"dave","editor");
    const page=await person("dave",lang,"jadawel","#live/"+id);
    await saved(page);
    await plant(page,id,server.stored(id).list().find((n:any)=>n.kind==="sheet").id,[{cell:"c:6:8",value:"=7+9",refused:"changed"}]);
    await page.reload();
    await refusal(page,ar).box.waitFor();
    if(how==="ended") delete store.row.policy.grants.dave; else server.grant(id,"dave","commenter");
    [...sockets].find((end:any)=>end.who==="dave").ws.close(how==="live"?4001:4003);
    const words:{[how:string]:[string,string]}={
      reduced:["Edits that were not sent or may not have been applied are deleted. Deleted now: 1.","حُذفت التعديلات التي لم تُرسل أو ربما لم تُطبَّق. المحذوف الآن: 1."],
      ended:["Changes that were not sent or may not have been applied, and are deleted now: 1.","تغييرات لم تُرسل أو ربما لم تُطبَّق وحُذفت الآن: 1."],
      live:["Changes that were not sent or may not have been applied: 1.","تغييرات لم تُرسل أو ربما لم تُطبَّق: 1."]};
    await page.locator(".live-message").filter({hasText:words[how][ar?1:0]}).waitFor();
    await t.waitFor(async()=>assert.deepEqual(await kept(page),[]));
    assert.equal(await refusal(page,ar).box.count(),0);
    await well(page);
  });

  for(const lang of ["en","ar"]) for(const how of ["role","grant"]) for(const then of ["open","copy"]) await t.test("the right has ended and the connection has not heard of it, "+how+" and "+then+", in "+lang,{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    await first.close();
    server.grant(id,"dave","editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), {box,copy}=refusal(page,ar);
    await saved(page);
    await plant(page,id,server.stored(id).list().find((n:any)=>n.kind==="sheet").id,[{cell:"c:6:8",value:"=7+9",refused:"changed"}]);
    await page.reload();
    await box.waitFor();
    if(engine===chromium) {
      await page.context().grantPermissions(["clipboard-read","clipboard-write"]);
      await page.evaluate(()=>navigator.clipboard.writeText("from before"));
    }
    // Whatever shows it again from here on is noted, however short.
    await page.evaluate(()=>{
      const state=globalThis as any, panel=document.querySelector("dialog.live-panel")!;
      state.shown=0;
      state.watch=()=>new MutationObserver(list=>{ for(const {addedNodes} of list) for(const node of addedNodes) if(node.textContent?.includes("=7+9")) state.shown++; }).observe(panel,{childList:true,subtree:true});
    });
    const end=()=>{ if(how==="role") server.grant(id,"dave","commenter"); else store.envelopes.delete("dave"); };
    if(then==="open") {
      await page.keyboard.press("Escape");
      await page.locator("dialog.live-panel").waitFor({state:"hidden"});
      await page.evaluate(()=>{ (globalThis as any).watch(); });
      end();
      await page.locator("#liveShare").click();
    } else {
      await page.evaluate(()=>{ (globalThis as any).watch(); });
      end();
      await copy.click();
    }
    await page.locator(".live-message").filter({hasText:how==="role"?ar?"تغييرات لم تُرسل أو ربما لم تُطبَّق: 1.":"Changes that were not sent or may not have been applied: 1.":
      ar?"تغييرات لم تُرسل أو ربما لم تُطبَّق وحُذفت الآن: 1.":"Changes that were not sent or may not have been applied, and are deleted now: 1."}).waitFor();
    assert.deepEqual([await box.count(),await page.evaluate(()=>(globalThis as any).shown)],[0,0]);
    if(engine===chromium) assert.equal(await page.evaluate(()=>navigator.clipboard.readText()),"from before");
    await t.waitFor(async()=>assert.deepEqual(await kept(page),[]));
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("what was dismissed stays so in every tab and in the server's copy, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    await first.close();
    server.grant(id,"dave","editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), {box,dismiss}=refusal(page,ar), target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id;
    await saved(page);
    let visits=0, settles=0;
    const visit=(p=page)=>p.goto(server.origin+"/"+lang+"/jadawel?"+(++visits)+"#live/"+id), local=(p=page)=>p.locator('output[data-state="local"]').waitFor();
    const copies=()=>page.evaluate(async id=>(await (await fetch("/v1/live/"+id+"/recovery")).json()).branches.length,id);
    await page.context().route("**/settle",route=>{ settles++; return route.continue(); });

    // One edit of two cells. Each tab dismisses one of them, and has not heard of the other.
    for(const together of [false,true]) {
      await plant(page,id,target,[{cell:"c:6:8",value:"=7+9",refused:"changed"},{cell:"c:7:8",value:"=8+9",refused:"changed"}],{one:true});
      const second=await page.context().newPage(), other=refusal(second,ar);
      second.setDefaultTimeout(15000);
      for(const p of [page,second]) { await visit(p); await local(p); }
      await box.waitFor(); await other.box.waitFor();
      const presses=[()=>dismiss.first().click(),()=>other.dismiss.last().click()];
      if(together) await Promise.all(presses.map(press=>press()));
      else for(const [n,press] of presses.entries()) { await press(); await t.waitFor(async()=>assert.equal(await [dismiss,other.dismiss][n].count(),1)); }
      await t.waitFor(async()=>assert.deepEqual(await kept(page),[]),{timeout:20000});
      await second.close();
      await visit();
      await saved(page);
      assert.deepEqual([await box.count(),await kept(page)],[0,[]]);
    }

    // The server has a copy of it, and of an older one that it goes on top of, and takes no newer copy.
    const number=crypto.randomUUID(), older=crypto.randomUUID(), standing=server.stored(id).get(target).attrs["c:6:8"], before=store.row.rev;
    await plant(page,id,target,[{cell:"c:6:8",value:"=5+9",id:number,again:older,over:[number]},
      {cell:"c:6:8",value:"=7+9",refused:"changed",id:number,over:[number,older]}],{synced:true});
    await visit();
    await box.waitFor();
    assert.equal(await dismiss.count(),1);
    const refuse=(route:Route)=>["PUT","DELETE"].includes(route.request().method())?route.fulfill({status:503,json:{}}):route.fallback();
    await page.route("**/recovery/*",refuse);
    await dismiss.click();
    await saved(page);
    assert.equal(await copies(),1);
    // What is left on the device says without the key that it waits for nothing.
    const left=await kept(page);
    assert.ok(left.length>0 && left.every(row=>row.includes('"idle":true')));
    for(let turn=0;turn<2;turn++) {
      await visit();
      await saved(page);
      assert.deepEqual([await box.count(),settles,await copies()],[0,0,1]);
    }
    await page.unroute("**/recovery/*",refuse);
    await visit();
    await saved(page);
    await t.waitFor(async()=>assert.deepEqual([await kept(page),await copies()],[[],0]),{timeout:20000});
    await visit();
    await saved(page);
    assert.deepEqual([await box.count(),settles,store.row.rev,server.stored(id).get(target).attrs["c:6:8"]],[0,0,before,standing]);

    // The device has lost its rows, and the server's copy cannot be read at first. What is written meanwhile
    // does not go over it.
    await plant(page,id,target,[{cell:"c:6:8",value:"=7+9",refused:"changed"}],{synced:true});
    await page.evaluate(()=>new Promise<void>((resolve,reject)=>{
      const opening=indexedDB.open("maktab-live");
      opening.onsuccess=()=>{
        const tx=opening.result.transaction("edits","readwrite");
        tx.objectStore("edits").clear();
        tx.oncomplete=()=>{ opening.result.close(); resolve(); };
        tx.onabort=()=>reject(tx.error);
      };
    }));
    const unread=(route:Route)=>route.request().method()==="GET"?route.fulfill({status:503,json:{}}):route.fallback();
    await page.route("**/recovery",unread);
    await visit();
    await saved(page);
    assert.deepEqual([await box.count(),await kept(page)],[0,[]]);
    await page.unroute("**/recovery",unread);
    const {rev}=store.row;
    await page.locator('[data-cell="1,1"]').click();
    await page.keyboard.type("beside it");
    await page.keyboard.press("Enter");
    await t.waitFor(()=>assert.equal(store.row.rev,rev+1),{timeout:20000});
    await t.waitFor(async()=>assert.equal((await kept(page)).length,1),{timeout:20000});
    await visit();
    await box.getByText("=7+9",{exact:true}).waitFor();
    await dismiss.click();
    await saved(page);
    await t.waitFor(async()=>assert.deepEqual([await kept(page),await copies()],[[],0]),{timeout:20000});
    assert.equal(server.stored(id).get(target).attrs["c:1:1"],"beside it");
    await well(page);
  });

  for(const lang of ["en","ar"]) for(const how of ["sends","loses the right"]) await t.test("nobody else ever sees a dismissed value when the rest of the edits "+(how==="sends"?"go out":"cannot go out")+", in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    await first.close();
    for(const name of ["dave","bob"]) server.grant(id,name,"editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), bob=await person("bob",lang,"jadawel","#live/"+id), target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id;
    for(const p of [page,bob]) await saved(p);
    const cell=(p:Page,at:string)=>p.locator('[data-cell="'+at+'"]'), {rev}=store.row, was=await cell(bob,"6,8").textContent();
    // Whatever Bob is shown is noted, however short.
    await bob.evaluate(()=>{
      const state=globalThis as any;
      state.shown=0;
      new MutationObserver(()=>{ if(document.body.textContent!.includes("=7+9")) state.shown++; }).observe(document.body,{childList:true,subtree:true,characterData:true});
    });
    server.offline("dave");
    await page.locator('output[data-state="offline"]').waitFor();
    for(const [at,text] of [["6,8","=7+9"],["7,8","built on it"]]) { await cell(page,at).click(); await page.keyboard.type(text); await page.keyboard.press("Enter"); }
    await t.waitFor(async()=>assert.equal((await kept(page)).length,2),{timeout:20000});
    const path=await page.evaluate(()=>performance.getEntriesByType("resource").find(e=>e.name.includes("/live-journal."))!.name);
    // The document is closed here, and the first one of them is dismissed before it is opened again.
    await page.goto(server.origin+"/"+lang+"/jadawel?closed");
    server.online("dave");
    await page.evaluate(async({id,target,path})=>{
      const {provision}=await import(path), info=await (await fetch("/v1/live/"+id+"/room")).json(), store=await provision(id,info);
      const [{key}]=await store.list();
      await store.update(key,(value:any)=>({...value,over:[],gone:[JSON.stringify([target,"c:6:8"])]}));
      store.close();
    },{id,target,path});
    if(how!=="sends") server.grant(id,"dave","viewer");
    await page.goto(server.origin+"/"+lang+"/jadawel?again#live/"+id);
    if(how==="sends") {
      await saved(page);
      await t.waitFor(()=>assert.equal(store.row.rev,rev+1),{timeout:20000});
      for(const p of [page,bob]) await cell(p,"7,8").getByText("built on it",{exact:true}).waitFor();
    }
    await t.waitFor(async()=>assert.deepEqual(await kept(page),[]),{timeout:20000});
    await saved(bob);
    assert.deepEqual([store.row.rev,await cell(bob,"6,8").textContent(),await bob.evaluate(()=>(globalThis as any).shown)],[how==="sends"?rev+1:rev,was,0]);
    assert.notEqual(server.stored(id).get(target).attrs["c:6:8"],"=7+9");
    assert.ok(!store.entries.some(({update}:any)=>Buffer.from(update).toString("latin1").includes("7+9")));
    await well(bob);
  });

  for(const lang of ["en","ar"]) await t.test("if the device cannot note what was dismissed, nothing goes out, and the saved copy says what that was, in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    await first.close();
    for(const name of ["dave","bob"]) server.grant(id,name,"editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), bob=await person("bob",lang,"jadawel","#live/"+id), target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id;
    for(const p of [page,bob]) await saved(p);
    const cell=(p:Page,at:string)=>p.locator('[data-cell="'+at+'"]'), {rev}=store.row;
    server.offline("dave");
    await page.locator('output[data-state="offline"]').waitFor();
    for(const [at,text] of [["6,8","=7+9"],["7,8","built on it"]]) { await cell(page,at).click(); await page.keyboard.type(text); await page.keyboard.press("Enter"); }
    await t.waitFor(async()=>assert.equal((await kept(page)).length,2),{timeout:20000});
    const path=await page.evaluate(()=>performance.getEntriesByType("resource").find(e=>e.name.includes("/live-journal."))!.name);
    await page.goto(server.origin+"/"+lang+"/jadawel?closed");
    server.online("dave");
    await page.evaluate(async({id,target,path})=>{
      const {provision}=await import(path), info=await (await fetch("/v1/live/"+id+"/room")).json(), store=await provision(id,info);
      const [{key}]=await store.list();
      await store.update(key,(value:any)=>({...value,over:[],gone:[JSON.stringify([target,"c:6:8"])]}));
      store.close();
    },{id,target,path});
    // From here on the database takes back whatever would change a row.
    await page.addInitScript(()=>{
      const put=IDBObjectStore.prototype.put;
      IDBObjectStore.prototype.put=function(...args){
        const asked=put.apply(this,args);
        if(this.name==="edits") asked.addEventListener("success",()=>this.transaction.abort());
        return asked;
      };
    });
    await page.goto(server.origin+"/"+lang+"/jadawel?again#live/"+id);
    await allowDownloads(page);
    await button(page,ar?"فتح نسخة الاسترداد":"Open recovery copy").click();
    const [copy]=await Promise.all([page.waitForEvent("download"),button(page,ar?"حفظ نسخة مستقلة":"Save a separate copy").click()]);
    const {pending}=JSON.parse(readFileSync(await copy.path(),"utf8"));
    assert.deepEqual(pending.map(({dismissed=null,...all}:any)=>[...(all.intents??[all]).map(({key,value}:any)=>[key,value]),dismissed]),
      [[["c:6:8","=7+9"],[{target,cell:"c:6:8"}]],[["c:7:8","built on it"],null]]);
    await saved(bob);
    assert.equal(store.row.rev,rev);
    assert.ok(!store.entries.some(({update}:any)=>/7\+9|built on it/.test(Buffer.from(update).toString("latin1"))));
    await well(bob);
  });

  for(const lang of ["en","ar"]) await t.test("the copy of another tab is saved with all that it has, and is not left on the screen after that, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("jadawel",fixture("sales-en-light.xlsx"));
    for(const name of ["dave","erin"]) server.grant(id,name,"editor");
    const first=await person("dave",lang,"jadawel","#live/"+id), second=await first.context().newPage();
    second.setDefaultTimeout(15000);
    await saved(first);
    /** Nothing that this tab writes gets to the room. */
    const mute=(page:Page)=>page.evaluate(()=>{ WebSocket.prototype.send=()=>{}; });
    const write=async(cell:string,text:string,rows:number)=>{
      await first.locator('[data-cell="'+cell+'"]').click();
      await first.keyboard.type(text);
      await first.keyboard.press("Enter");
      await t.waitFor(async()=>assert.equal((await kept(first)).length,rows),{timeout:20000});
    };
    await mute(first);
    await write("6,8","canary one",1);
    await second.addInitScript(()=>{
      const real=WebSocket.prototype.send, greeted=new WeakSet();
      WebSocket.prototype.send=function(this:WebSocket,data:any){ if(!greeted.has(this)) { greeted.add(this); real.call(this,data); } };
    });
    await second.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
    await second.locator('td[data-cell="6,8"]').filter({hasText:"canary one"}).waitFor();
    // Only the first tab has this one, and then it sets both aside.
    await write("7,8","canary two",2);
    const sockets=server.rooms.get(id).sockets, daves=()=>[...sockets].filter((s:any)=>s.who==="dave");
    assert.equal(daves().length,2);
    daves()[0].ws.close(4002);
    await first.locator(".recovery-prompt").waitFor();
    await t.waitFor(async()=>assert.equal((await kept(first)).length,0),{timeout:20000});
    await first.close();
    const open=button(second,ar?"فتح نسخة الاسترداد":"Open recovery copy"), save=button(second,ar?"حفظ نسخة مستقلة":"Save a separate copy");
    for(const end of daves()) end.ws.close(1011);
    await open.waitFor();
    // What was open here is another document than the copy.
    assert.deepEqual([await second.locator(".live-content td[data-cell]").count(),await save.count()],[0,0]);
    await allowDownloads(second);
    await open.click();
    await second.locator('td[data-cell="7,8"]').filter({hasText:"canary two"}).waitFor();
    const [copy]=await Promise.all([second.waitForEvent("download"),save.click()]);
    const text=readFileSync(await copy.path(),"utf8"), {pending=null}=JSON.parse(text);
    assert.deepEqual([pending,...["canary one","canary two"].map(word=>text.includes(word))],[null,true,true]);

    // Dave has it. The copy goes, and then the room cannot be opened again.
    const room="**/v1/live/"+id+"/room", arrived=Promise.withResolvers<void>(), go=Promise.withResolvers<void>();
    let asked=0;
    // The first of these questions are still about whose copy it is.
    await second.route(room,async route=>{
      if(await second.locator(".recovery-prompt").count()) return route.fallback();
      if(!asked++) arrived.resolve();
      await go.promise;
      await route.abort();
    });
    await button(second,ar?"لديّ النسخة":"I have the copy").click();
    await arrived.promise;
    const nothing=async()=>{ await concealed(second); assert.equal(await second.locator(".live-content td[data-cell]").count(),0); };
    await nothing();
    go.resolve();
    await button(second,ar?"فتح المستند من جديد":"Open the document again").waitFor();
    await nothing();
    // Somebody else comes, and there is nothing of it for them either.
    await second.context().addCookies([{name:"who",value:"erin",url:server.origin}]);
    await second.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    await nothing();
    await second.unroute(room);
    await button(second,ar?"فتح المستند من جديد":"Open the document again").click();
    await second.locator(".live-content td[data-cell]").first().waitFor();
    await concealed(second);
    for(const cell of ["c:6:8","c:7:8"]) assert.ok(!/canary/.test(server.stored(id).list()[0].attrs[cell]??""));
    await well(alice,second);
  });

  for(const lang of ["en","ar"]) await t.test("the saved copy names a dismissed value that its document shows, in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    await first.close();
    for(const name of ["dave","bob"]) server.grant(id,name,"editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), bob=await person("bob",lang,"jadawel","#live/"+id), target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id;
    for(const p of [page,bob]) await saved(p);
    const {rev}=store.row;
    server.offline("dave");
    await page.locator('output[data-state="offline"]').waitFor();
    await page.locator('[data-cell="6,8"]').click();
    await page.keyboard.type("=7+9");
    await page.keyboard.press("Enter");
    await button(page,ar?"إضافة ورقة":"Add sheet").click();
    await t.waitFor(async()=>assert.equal((await kept(page)).length,2),{timeout:20000});
    const path=await page.evaluate(()=>performance.getEntriesByType("resource").find(e=>e.name.includes("/live-journal."))!.name);
    await page.goto(server.origin+"/"+lang+"/jadawel?closed");
    server.online("dave");
    // It may have been on its way when it was dismissed. So the new sheet cannot be written without it.
    await page.evaluate(async({id,target,path})=>{
      const {provision}=await import(path), info=await (await fetch("/v1/live/"+id+"/room")).json(), store=await provision(id,info);
      const [{key}]=await store.list();
      await store.update(key,(value:any)=>({...value,over:[],gone:[JSON.stringify([target,"c:6:8"])],tried:true}));
      store.close();
    },{id,target,path});
    await page.goto(server.origin+"/"+lang+"/jadawel?again#live/"+id);
    await allowDownloads(page);
    await button(page,ar?"فتح نسخة الاسترداد":"Open recovery copy").click();
    const [copy]=await Promise.all([page.waitForEvent("download"),button(page,ar?"حفظ نسخة مستقلة":"Save a separate copy").click()]);
    const text=readFileSync(await copy.path(),"utf8"), {pending=null,dismissed}=JSON.parse(text);
    assert.deepEqual([pending,dismissed],[null,[{target,cell:"c:6:8",value:"=7+9"}]]);
    // It is in the document of that file as well, and only this tells it from the rest.
    assert.equal(text.split("=7+9").length,3);
    await saved(bob);
    assert.equal(store.row.rev,rev);
    await well(bob);
  });

  for(const lang of ["en","ar"]) for(const settled of [false,true])
  await t.test("the copy of a tab that heard nothing names all that another one dismissed"+(settled?" and put right":"")+", in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    server.grant(id,"dave","editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id, {rev}=store.row;
    await saved(page);
    await allowDownloads(page);
    // Nothing reaches the room from here on, and the page does not take the connection for dead.
    // Or the room gets it, and only the page never hears that.
    await page.evaluate(settled=>{
      const send=WebSocket.prototype.send;
      WebSocket.prototype.send=function(this:any,data:any){ if(settled) { this.onmessage=null; send.call(this,data); } };
      WebSocket.prototype.close=()=>{};
    },settled);
    for(const text of ["=7+9","=8+9"]) { await page.locator('[data-cell="6,8"]').click(); await page.keyboard.type(text); await page.keyboard.press("Enter"); }
    await t.waitFor(async()=>assert.equal((await kept(page)).length,2),{timeout:20000});
    if(settled) await t.waitFor(()=>assert.equal(store.row.rev,rev+2),{timeout:20000});
    const path=await page.evaluate(()=>performance.getEntriesByType("resource").find(e=>e.name.includes("/live-journal."))!.name);
    // Both were dismissed in other tabs, and one of those has taken them out of the journal.
    const other=await page.context().newPage();
    other.setDefaultTimeout(15000);
    await other.goto(server.origin+"/"+lang+"/jadawel?other");
    await other.evaluate(async({id,target,path})=>{
      const {provision}=await import(path), info=await (await fetch("/v1/live/"+id+"/room")).json(), store=await provision(id,info);
      for(const {key} of await store.list()) await store.update(key,(value:any)=>({...value,over:[],gone:[JSON.stringify([target,"c:6:8"])],tried:true}));
      store.close();
    },{id,target,path});
    await other.goto(server.origin+"/"+lang+"/jadawel?again#live/"+id);
    await saved(other);
    await t.waitFor(async()=>assert.deepEqual([(await kept(other)).length,store.row.rev],[0,settled?rev+3:rev]),{timeout:20000});
    await other.close();
    await button(page,ar?"تسجيل الخروج":"Sign out").click();
    await button(page,ar?"حفظ نسخة منها أو تجاهلها":"Save a copy or discard them").click();
    const card=page.getByRole("region",{name:ar?"عُثر على تعديلات لم تُرسل":"Unsent edits found"});
    await card.getByText(ar?"تغييرات لم تُرسل: 2":"Unsent changes: 2",{exact:true}).waitFor();
    const [copy]=await Promise.all([page.waitForEvent("download"),card.getByRole("button",{name:ar?"حفظ نسخة مستقلة":"Save a separate copy"}).click()]);
    const {pending=null,dismissed}=JSON.parse(readFileSync(await copy.path(),"utf8"));
    assert.deepEqual([pending,dismissed],[null,["=7+9","=8+9"].map(value=>({target,cell:"c:6:8",value}))]);
    assert.equal(store.row.rev,settled?rev+3:rev);
    await well(alice);
  });

  for(const lang of ["en","ar"]) await t.test("edits come back from the server's copy all at once, and go out in the order in which they were written, in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    await first.close();
    for(const name of ["dave","bob"]) server.grant(id,name,"editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), bob=await person("bob",lang,"jadawel","#live/"+id);
    for(const p of [page,bob]) await saved(p);
    const cell=(p:Page,at:string)=>p.locator('[data-cell="'+at+'"]'), {rev}=store.row;
    server.offline("dave");
    await page.locator('output[data-state="offline"]').waitFor();
    for(const [at,text] of [["6,8","the earlier one"],["7,8","the later one"]]) { await cell(page,at).click(); await page.keyboard.type(text); await page.keyboard.press("Enter"); }
    await t.waitFor(async()=>assert.equal((await kept(page)).length,2),{timeout:20000});
    const path=await page.evaluate(()=>performance.getEntriesByType("resource").find(e=>e.name.includes("/live-journal."))!.name);
    await page.goto(server.origin+"/"+lang+"/jadawel?closed");
    server.online("dave");
    const counts=await page.evaluate(async({id,path})=>{
      const {provision}=await import(path), info=await (await fetch("/v1/live/"+id+"/room")).json();
      // What a device can lose by itself, without a word about it.
      const lose=(all:boolean)=>new Promise<void>((ok,fail)=>{
        const opening=indexedDB.open("maktab-live");
        opening.onerror=()=>fail(opening.error);
        opening.onsuccess=()=>{
          const db=opening.result, tx=db.transaction("edits","readwrite"), edits=tx.objectStore("edits"), keys=edits.getAllKeys();
          keys.onsuccess=()=>{ for(const key of all?keys.result:keys.result.slice(0,1)) edits.delete(key); };
          tx.oncomplete=()=>{ db.close(); ok(); };
          tx.onabort=()=>fail(tx.error);
        };
      });
      const rows=async()=>{ const store=await provision(id,info), {length}=await store.list(); store.close(); return length; };
      const before=await provision(id,info);
      before.schedule();
      while(!(await (await fetch("/v1/live/"+id+"/recovery")).json()).branches.length) await new Promise(go=>setTimeout(go,50));
      before.close();
      await lose(true);
      // The second of them cannot be written. Then the first one is not here either.
      const add=IDBObjectStore.prototype.add;
      let adds=0;
      IDBObjectStore.prototype.add=function(...args){ if(this.name==="edits" && ++adds===2) throw new DOMException("full","QuotaExceededError"); return add.apply(this,args); };
      const broken=await rows();
      IDBObjectStore.prototype.add=add;
      const whole=await rows();
      await lose(false);
      return [adds,broken,whole];
    },{id,path});
    assert.deepEqual(counts,[2,0,2]);
    // Only the later one is left here, so the earlier one comes back behind it.
    assert.equal((await kept(page)).length,1);
    await page.goto(server.origin+"/"+lang+"/jadawel?again#live/"+id);
    await saved(page);
    for(const p of [page,bob]) for(const [at,text] of [["6,8","the earlier one"],["7,8","the later one"]]) await cell(p,at).getByText(text,{exact:true}).waitFor();
    assert.equal(store.row.rev,rev+2);
    assert.deepEqual(store.entries.slice(-2).map(({update}:any)=>/the (earlier|later) one/.exec(Buffer.from(update).toString("latin1"))?.[1]),["earlier","later"]);
    await t.waitFor(async()=>assert.deepEqual(await kept(page),[]),{timeout:20000});
    await well(bob);
  });

  for(const lang of ["en","ar"]) await t.test("what one tab asks for again stays so when another one dismisses the rest, in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx"));
    await first.close();
    server.grant(id,"dave","editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), {box,retry,dismiss}=refusal(page,ar), target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id;
    await saved(page);
    let visits=0, settles=0;
    const visit=(p=page)=>p.goto(server.origin+"/"+lang+"/jadawel?"+(++visits)+"#live/"+id);
    // The room does not say what becomes of the one that is asked for again.
    await page.context().route("**/settle",route=>{ settles++; return route.fulfill({status:503,json:{}}); });
    await plant(page,id,target,[{cell:"c:6:8",value:"=7+9",refused:"size"},{cell:"c:7:8",value:"=8+9",refused:"size"}],{one:true});
    const second=await page.context().newPage(), other=refusal(second,ar);
    second.setDefaultTimeout(15000);
    for(const p of [page,second]) await visit(p);
    await box.waitFor(); await other.box.waitFor();
    await retry.first().click();
    await t.waitFor(async()=>assert.deepEqual([await dismiss.count(),settles>0],[1,true]),{timeout:20000});
    await other.dismiss.last().click();
    await t.waitFor(async()=>assert.equal(await other.dismiss.count(),1));
    await page.close();
    // Nothing is refused any more: one is dismissed, and the other one is asked for.
    settles=0;
    await visit(second);
    await t.waitFor(()=>assert.ok(settles>0),{timeout:20000});
    await second.locator('output[data-state="local"]').waitFor();
    assert.deepEqual([await other.box.count(),(await kept(second)).length],[0,1]);
    await well(second);
  });

  for(const lang of ["en","ar"]) for(const how of ["closed","open"]) await t.test("without locks a late copy of the journal does not bring back what was dismissed, from a tab that is "+how+", in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx"));
    await first.close();
    server.grant(id,"dave","editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), {box,dismiss}=refusal(page,ar), target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id;
    await saved(page);
    await page.context().addInitScript(()=>{ Object.defineProperty(Navigator.prototype,"locks",{configurable:true,value:undefined}); });
    let visits=0;
    const visit=(p=page)=>p.goto(server.origin+"/"+lang+"/jadawel?"+(++visits)+"#live/"+id);
    await plant(page,id,target,[{cell:"c:6:8",value:"=7+9",refused:"changed"},{cell:"c:7:8",value:"=8+9",refused:"changed"}],{one:true,synced:true});
    const second=await page.context().newPage(), other=refusal(second,ar);
    second.setDefaultTimeout(15000);
    const copies=()=>second.evaluate(async id=>(await (await fetch("/v1/live/"+id+"/recovery")).json()).branches.length,id);
    for(const p of [page,second]) await visit(p);
    await box.waitFor(); await other.box.waitFor();
    assert.equal(await page.evaluate(()=>navigator.locks),undefined);

    // The next copy of the first tab is on its way for as long as the test wants.
    await page.evaluate(()=>{
      const real=globalThis.fetch, state=globalThis as any;
      globalThis.fetch=async(path,init)=>{
        if(init?.method!=="PUT" || !String(path).includes("/recovery/")) return real(path,init);
        globalThis.fetch=real;
        const body=new Uint8Array(await (init.body as Blob).arrayBuffer());
        state.copy={path:String(path),headers:init.headers,body:Array.from(body)};
        await new Promise<void>(go=>{ state.send=go; });
        return real(path,{...init,body,signal:undefined});
      };
    });
    await dismiss.first().click();
    await page.waitForFunction(()=>(globalThis as any).send);
    const copy=await page.evaluate(()=>(globalThis as any).copy);
    await other.dismiss.last().click();
    await t.waitFor(async()=>assert.deepEqual([await kept(second),await copies()],[[],0]),{timeout:20000});
    if(how==="closed") {
      await page.close();
      assert.ok(await second.evaluate(async({path,headers,body})=>(await fetch(path,{method:"PUT",headers,body:new Uint8Array(body)})).ok,copy));
      assert.equal(await copies(),1);
    } else {
      // That tab sees that there is less by now, and takes its copy back by itself.
      const sent=page.waitForResponse(reply=>reply.request().method()==="PUT" && reply.url().endsWith(copy.path));
      await page.evaluate(()=>{ (globalThis as any).send(); });
      assert.ok((await sent).ok());
      await t.waitFor(async()=>assert.equal(await copies(),0),{timeout:20000});
      await page.close();
    }
    for(let turn=0;turn<2;turn++) {
      await visit(second);
      await saved(second);
      assert.deepEqual([await other.box.count(),await kept(second)],[0,[]]);
      await t.waitFor(async()=>assert.equal(await copies(),0),{timeout:20000});
    }
    await well(second);
  });

  for(const lang of ["en","ar"]) for(const how of ["writer","account","key"]) await t.test("to write in a cell settles what was refused there only for its writer, by "+how+", in "+lang,{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    await first.close();
    for(const name of ["dave","erin"]) server.grant(id,name,"editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), {box}=refusal(page,ar), target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id;
    await saved(page);
    await plant(page,id,target,[{cell:"c:6:8",value:"=7+9",refused:"changed"}]);
    await page.reload();
    await box.waitFor();
    const {rev}=store.row, beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const unsure=button(page,ar?"إظهار ما لم يُطبَّق":"Show what was not applied");
    // The window has not heard of the other account, and no answer says so yet. Or nobody can tell about the grant.
    if(how==="account") { await beCalled("erin"); await holdAnswer(page,"/room"); }
    if(how==="key") await page.route("**/recovery/key",route=>route.fulfill({status:503,json:{}}));
    await page.locator('[data-cell="6,8"]').click();
    await page.keyboard.type("written anew");
    await page.keyboard.press("Enter");
    await t.waitFor(()=>assert.equal(store.row.rev,rev+1),{timeout:20000});
    if(how==="writer") {
      await saved(page);
      await t.waitFor(async()=>assert.deepEqual([await box.count(),await unsure.count(),await kept(page)],[0,0,[]]),{timeout:20000});
      return void await well(page);
    }
    // What was written has arrived. The refusal is still in the journal, and nobody has decided about it.
    const stays=()=>t.waitFor(async()=>assert.equal((await kept(page)).length,1),{timeout:20000});
    if(how==="account") {
      await answerHeld(page);
      await stays();
      await giveAnswer(page);
      await button(page,ar?"إظهار ما كان يُكتب":"Show what was being written").waitFor();
      assert.equal(await box.isVisible(),false);
      await stays();
      await beCalled("dave");
      await page.evaluate(()=>{ window.dispatchEvent(new Event("focus")); });
    } else {
      await unsure.waitFor();
      assert.equal(await box.count(),0);
      await stays();
      await page.unroute("**/recovery/key");
      await unsure.click();
    }
    await box.getByText("=7+9",{exact:true}).waitFor();
    await page.reload();
    await box.getByText("=7+9",{exact:true}).waitFor();
    assert.equal((await kept(page)).length,1);
    assert.equal(server.stored(id).get(target).attrs["c:6:8"],"written anew");
    await well(page);
  });

  for(const lang of ["en","ar"]) for(const how of ["the same grant","a new grant","another tab"]) await t.test("an old refusal of the room deletes nothing that was written since, under "+how+", in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    await first.close();
    server.grant(id,"dave","editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id;
    await saved(page);
    await plant(page,id,target,[{cell:"c:6:8",value:"=7+9",refused:"changed"}]);
    // Only the test decides how long an answer is on its way.
    await page.addInitScript(()=>{ AbortSignal.timeout=()=>new AbortController().signal; });
    const held=Promise.withResolvers<Record<string,string>>(), gate=Promise.withResolvers<void>();
    let asked=0, old:Record<string,string>|undefined;
    await page.route("**/room",async route=>{
      if(route.request().method()!=="GET") return route.fallback();
      asked++;
      if(asked===1) {
        const answer=await route.fetch();
        assert.equal(answer.status(),403);
        held.resolve(answer.headers());
        await gate.promise;
        return route.fulfill({response:answer});
      }
      // Also if the next answer after that is an old one: what is newer was not there when it was asked.
      if(old) return route.fulfill({status:403,json:{},headers:{"live-actor":old["live-actor"]}});
      return route.continue();
    });
    delete store.row.policy.grants.dave;
    if(how==="a new grant") store.envelopes.delete("dave");
    await page.goto(server.origin+"/"+lang+"/jadawel?1#live/"+id);
    const headers=await held.promise;
    assert.ok(headers["live-actor"]);

    // The right is back, and somebody presses again before the first answer has come.
    server.grant(id,"dave","editor");
    let writer=page;
    if(how==="another tab") {
      writer=await page.context().newPage();
      writer.setDefaultTimeout(15000);
      await writer.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
    } else await button(page,ar?"إعادة المحاولة":"Try again").click();
    const cell=writer.locator('[data-cell="1,1"]'), before=how==="a new grant"?0:1;
    await cell.waitFor();
    await t.waitFor(async()=>assert.equal((await kept(writer)).length,before),{timeout:20000});
    // It is only on the device.
    await writer.evaluate(()=>{ WebSocket.prototype.send=()=>{}; });
    await cell.click();
    await writer.keyboard.type("later");
    await writer.keyboard.press("Enter");
    await t.waitFor(async()=>assert.equal((await kept(writer)).length,before+1),{timeout:20000});

    const sofar=asked, denied=page.locator(".live-message").filter({hasText:ar?"لا تملك صلاحية الوصول إلى هذا المستند.":"You have no access to this document."});
    if(how!=="another tab") old=headers;
    gate.resolve();
    if(how==="another tab") {
      // This tab asks once more, and hears that the right is there.
      await denied.waitFor();
      assert.equal(asked,sofar+1);
    } else await page.waitForTimeout(600);
    assert.equal((await kept(writer)).length,before+1);
    if(how!=="another tab") assert.equal(await denied.count(),0);
    old=undefined;
    await writer.reload();
    await t.waitFor(()=>assert.equal(server.stored(id).get(target).attrs["c:1:1"],"later"),{timeout:20000});
    if(before) await refusal(writer,ar).box.getByText("=7+9",{exact:true}).waitFor();
    await well(writer);
  });

  // The room has confirmed that the right is gone, and only then is it back. What is deleted after that answer is
  // what was there before it was asked for, and nothing if another tab has come in between.
  for(const [lang,locks] of [["en",true],["ar",false]] as const) for(const how of ["nobody","asks","opens","writes"]) await t.test("what an ended right has left goes only as it was when the room was asked, and "+how+" in another tab, "+(locks?"with":"without")+" locks, in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    await first.close();
    server.grant(id,"dave","editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id;
    await saved(page);
    await plant(page,id,target,[{cell:"c:6:8",value:"=7+9",refused:"changed"}]);
    if(!locks) await page.context().addInitScript(()=>{ Object.defineProperty(Navigator.prototype,"locks",{configurable:true,value:undefined}); });
    await page.addInitScript(()=>{ AbortSignal.timeout=()=>new AbortController().signal; });
    const sure=Promise.withResolvers<void>(), gate=Promise.withResolvers<void>();
    let asked=0;
    await page.route("**/room",async route=>{
      if(route.request().method()!=="GET" || ++asked!==2) return route.fallback();
      const answer=await route.fetch();
      assert.equal(answer.status(),403);
      sure.resolve();
      await gate.promise;
      await route.fulfill({response:answer});
    });
    delete store.row.policy.grants.dave;
    await page.goto(server.origin+"/"+lang+"/jadawel?1#live/"+id);
    await sure.promise;
    assert.equal((await kept(page)).length,1);

    // The same grant holds again, with the same key.
    server.grant(id,"dave","editor");
    const writer=await page.context().newPage(), {box}=refusal(writer,ar), cell=writer.locator('[data-cell="1,1"]');
    writer.setDefaultTimeout(15000);
    const keyed=Promise.withResolvers<void>(), key=Promise.withResolvers<void>();
    if(how!=="nobody") {
      // The server has given the right to the journal, and the tab has not heard of it yet.
      if(how==="asks") await writer.route("**/recovery/key",async route=>{
        const answer=await route.fetch();
        assert.ok(answer.ok());
        keyed.resolve();
        await key.promise;
        await route.fulfill({response:answer});
      },{times:1});
      await writer.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
      if(how==="asks") await keyed.promise; else await box.getByText("=7+9",{exact:true}).waitFor();
      assert.equal(await writer.evaluate(()=>!!navigator.locks),locks);
    }
    if(how==="writes") {
      // It is only on the device.
      await writer.evaluate(()=>{ WebSocket.prototype.send=()=>{}; });
      await cell.click();
      await writer.keyboard.type("later");
      await writer.keyboard.press("Enter");
      await t.waitFor(async()=>assert.equal((await kept(writer)).length,2),{timeout:20000});
    }
    gate.resolve();
    await page.locator(".live-message").filter({hasText:ar?"لا تملك صلاحية الوصول إلى هذا المستند.":"You have no access to this document."}).waitFor();
    assert.equal(asked,2);
    assert.equal((await kept(page)).length,{nobody:0,asks:1,opens:1,writes:2}[how]);
    if(how==="nobody") return void await well(page);
    key.resolve();
    await box.getByText("=7+9",{exact:true}).waitFor();
    for(let turn=0;turn<2;turn++) {
      await writer.reload();
      await box.getByText("=7+9",{exact:true}).waitFor();
      if(how==="writes") await t.waitFor(()=>assert.equal(server.stored(id).get(target).attrs["c:1:1"],"later"),{timeout:20000});
      await t.waitFor(async()=>assert.equal((await kept(writer)).length,1),{timeout:20000});
    }
    await well(writer);
  });

  for(const [lang,locks] of [["en",true],["ar",false]] as const) for(const how of ["gone","reduced"]) await t.test("an open tab whose right is "+how+" leaves what another tab writes meanwhile, "+(locks?"with":"without")+" locks, in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store,sockets}=server.rooms.get(id);
    await first.close();
    server.grant(id,"dave","editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id;
    await saved(page);
    await plant(page,id,target,[{cell:"c:6:8",value:"=7+9",refused:"changed"}]);
    if(!locks) await page.context().addInitScript(()=>{ Object.defineProperty(Navigator.prototype,"locks",{configurable:true,value:undefined}); });
    await page.addInitScript(()=>{ AbortSignal.timeout=()=>new AbortController().signal; });
    await page.reload();
    await refusal(page,ar).box.getByText("=7+9",{exact:true}).waitFor();
    const sure=Promise.withResolvers<void>(), gate=Promise.withResolvers<void>();
    await page.route("**/room",async route=>{
      const answer=await route.fetch();
      assert.equal(answer.status(),how==="gone"?403:200);
      sure.resolve();
      await gate.promise;
      await route.fulfill({response:answer});
    },{times:1});
    if(how==="gone") delete store.row.policy.grants.dave; else server.grant(id,"dave","commenter");
    for(const end of [...sockets].filter((end:any)=>end.who==="dave")) end.ws.close(how==="gone"?4003:4001);
    await sure.promise;

    server.grant(id,"dave","editor");
    const writer=await page.context().newPage(), {box}=refusal(writer,ar), cell=writer.locator('[data-cell="1,1"]');
    writer.setDefaultTimeout(15000);
    await writer.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
    await box.getByText("=7+9",{exact:true}).waitFor();
    await writer.evaluate(()=>{ WebSocket.prototype.send=()=>{}; });
    await cell.click();
    await writer.keyboard.type("later");
    await writer.keyboard.press("Enter");
    await t.waitFor(async()=>assert.equal((await kept(writer)).length,2),{timeout:20000});
    gate.resolve();
    if(how==="gone") {
      await page.locator(".live-message").filter({hasText:ar?"فتحت علامة تبويب أخرى المستند أو غيّرته":"Another tab has opened or changed the document meanwhile"}).waitFor();
      assert.equal((await kept(writer)).length,2);
    } else {
      // It goes on with what the room says by now, and can send what waits there itself.
      await page.waitForTimeout(600);
      assert.ok((await kept(writer)).length>0);
    }
    await page.close();
    await writer.reload();
    await t.waitFor(()=>assert.equal(server.stored(id).get(target).attrs["c:1:1"],"later"),{timeout:20000});
    await box.getByText("=7+9",{exact:true}).waitFor();
    await t.waitFor(async()=>assert.equal((await kept(writer)).length,1),{timeout:20000});
    await well(writer);
  });

  for(const [lang,locks] of [["en",true],["ar",false]] as const) await t.test("what is written in an open tab while a late answer takes its right away stays if the right is back, "+(locks?"with":"without")+" locks, in "+lang,{timeout:90000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {sockets}=server.rooms.get(id);
    await first.close();
    server.grant(id,"dave","editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id;
    await saved(page);
    if(!locks) await page.context().addInitScript(()=>{ Object.defineProperty(Navigator.prototype,"locks",{configurable:true,value:undefined}); });
    await page.addInitScript(()=>{ AbortSignal.timeout=()=>new AbortController().signal; });
    await page.reload();
    await saved(page);
    assert.equal(await page.evaluate(()=>!!navigator.locks),locks);
    const sure=Promise.withResolvers<void>(), gate=Promise.withResolvers<void>();
    await page.route("**/room",async route=>{
      const answer=await route.fetch();
      assert.equal((await answer.json()).role,"commenter");
      sure.resolve();
      await gate.promise;
      await route.fulfill({response:answer});
    },{times:1});
    server.grant(id,"dave","commenter");
    for(const end of [...sockets].filter((end:any)=>end.who==="dave")) end.ws.close(4001);
    await sure.promise;
    server.grant(id,"dave","editor");
    // Nothing of this page gets to the room, so only the device has it.
    await page.evaluate(()=>{ WebSocket.prototype.send=()=>{}; });
    await page.locator('[data-cell="1,1"]').click();
    await page.keyboard.type("later");
    await page.keyboard.press("Enter");
    await t.waitFor(async()=>assert.equal((await kept(page)).length,1),{timeout:20000});
    gate.resolve();
    await page.waitForTimeout(600);
    assert.equal((await kept(page)).length,1);
    assert.equal(server.stored(id).get(target).attrs["c:1:1"]==="later",false);
    await page.reload();
    await t.waitFor(()=>assert.equal(server.stored(id).get(target).attrs["c:1:1"],"later"),{timeout:20000});
    await saved(page);
    await t.waitFor(async()=>assert.deepEqual(await kept(page),[]),{timeout:20000});
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("what a closed tab has left is counted when the right ends, and its comment is not lost, in "+lang,{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {sockets}=server.rooms.get(id);
    await first.close();
    server.grant(id,"dave","editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id;
    await saved(page);
    const second=await page.context().newPage();
    await second.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
    await saved(second);
    await plant(second,id,target,[{cell:"c:6:8",value:"=7+9",refused:"changed"}],{note:"still mine"});
    await second.close();
    server.grant(id,"dave","commenter");
    for(const end of [...sockets].filter((end:any)=>end.who==="dave")) end.ws.close(4001);
    await page.locator(".live-message").filter({hasText:ar?"تغييرات لم تُرسل أو ربما لم تُطبَّق: 1.":"Changes that were not sent or may not have been applied: 1."}).waitFor();
    assert.equal(await page.getByLabel(ar?"علّق على التحديد":"Comment on the selection",{exact:true}).inputValue(),"still mine");
    assert.deepEqual(await kept(page),[]);
    await well(page);
  });

  for(const lang of ["en","ar"]) for(const how of ["role","grant"]) await t.test("what an ended right has left on the device goes with a word, and nothing else does, by "+how+", in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store,sockets,room}=server.rooms.get(id);
    for(const name of ["dave","erin"]) server.grant(id,name,"editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), {box}=refusal(page,ar);
    await saved(page);
    await plant(page,id,server.stored(id).list().find((n:any)=>n.kind==="sheet").id,[{cell:"c:6:8",value:"=7+9",refused:"changed"}]);
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const message=page.locator(".live-message"), told=message.filter({hasText:ar?"انتهت صلاحيتك السابقة لتعديل هذا المستند.":"Your earlier right to edit this document has ended."});
    let visits=0;
    const visit=()=>page.goto(server.origin+"/"+lang+"/jadawel?"+(++visits)+"#live/"+id), left=async()=>(await kept(page)).length;
    const stays=async()=>assert.deepEqual([await left(),await told.count()],[1,0]);
    await visit();
    await box.waitFor();

    // Nobody is signed in, or there is no answer.
    server.signOut("dave");
    await visit();
    await message.filter({hasText:ar?"سجّل الدخول لاسترداد تعديلاتك":"Sign in to recover your edits"}).waitFor();
    await stays();
    server.signIn("dave");
    server.offline("dave");
    await visit();
    await message.filter({hasText:/\S/}).waitFor();
    await stays();
    server.online("dave");
    // The first answer is an old one. The second says that it is over, or does not come.
    for(const fails of [false,true]) {
      let asked=0;
      await page.route("**/room",async route=>{
        if(route.request().method()!=="GET" || asked++>1) return route.continue();
        if(asked===2) return fails?route.fulfill({status:503,json:{}}):route.continue();
        const answer=await route.fetch();
        await route.fulfill({response:answer,json:{...await answer.json(),role:"viewer",waiting:false}});
      });
      // This visit goes by the first answer, and only shows the document.
      await visit();
      await saved(page);
      assert.ok(asked>1);
      await page.unroute("**/room");
      await stays();
      assert.equal(await box.count(),0);
    }
    await visit();
    await box.waitFor();
    // All places are taken. That is no end of the right.
    const like=[...sockets].find((end:any)=>end.who==="alice").deserializeAttachment();
    const seats=Array.from({length:100},()=>{
      let held={...like,session:crypto.randomUUID(),heard:0,at:undefined};
      const end:any={who:"seat",ws:{terminate(){},close(){}},send(){},close(){ sockets.delete(end); },
        serializeAttachment(value:any){ held=structuredClone(value); },deserializeAttachment:()=>structuredClone(held)};
      return end;
    });
    await page.goto("about:blank");
    for(const end of seats) sockets.add(end);
    await visit();
    await message.filter({hasText:ar?"يحرّر ١٠٠ شخص الآن.":"100 people are editing."}).waitFor();
    await stays();
    for(const end of seats) sockets.delete(end);
    await room.left(seats[0]);
    await box.waitFor();
    await stays();
    // A note from before it had the grant says nothing about which one it was.
    const note="maktab-live-index-"+id;
    const index=await page.evaluate(note=>sessionStorage.getItem(note)!,note), {generation:_,...legacy}=JSON.parse(index);
    await page.goto("about:blank");

    // The grant ends while another account is here. It neither hears of that nor deletes anything.
    if(how==="role") server.grant(id,"dave","viewer"); else store.envelopes.delete("dave");
    await beCalled("erin");
    await visit();
    await saved(page);
    await stays();
    assert.equal(await box.count(),0);
    await page.evaluate(([note,legacy])=>sessionStorage.setItem(note,legacy),[note,JSON.stringify(legacy)] as const);
    await beCalled("dave");
    await visit();
    await saved(page);
    await stays();
    await page.evaluate(([note,index])=>sessionStorage.setItem(note,index),[note,index] as const);

    // Its writer is back. That is said once, and the document is as it was.
    const before=store.row.rev;
    await visit();
    await told.waitFor();
    await saved(page);
    assert.deepEqual([await left(),await box.count(),store.row.rev],[0,0,before]);
    await visit();
    await saved(page);
    assert.deepEqual([await told.count(),await left()],[0,0]);
    // Nobody is asked to sign in for what is not there.
    server.signOut("dave");
    await visit();
    await message.filter({hasText:/\S/}).waitFor();
    assert.equal(await message.filter({hasText:ar?"سجّل الدخول لاسترداد تعديلاتك":"Sign in to recover your edits"}).count(),0);
    await well(first,page);
  });

  for(const lang of ["en","ar"]) for(const how of ["grant","access"]) await t.test("the same tab finds what it kept for an account that was away while its right ended, by "+how+", in "+lang,{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    for(const name of ["dave","erin"]) server.grant(id,name,"editor");
    const page=await person("dave",lang,"jadawel","#live/"+id), target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id;
    await saved(page);
    const told=page.locator(".live-message").filter({hasText:how==="grant"?ar?"انتهت صلاحيتك السابقة لتعديل هذا المستند.":"Your earlier right to edit this document has ended.":
      ar?"ما كان محفوظًا على هذا الجهاز حتى انتهاء صلاحيتك":"Work that was kept on this device until your access ended"});
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const left=async()=>(await kept(page)).length;
    let visits=0;
    const visit=()=>page.goto(server.origin+"/"+lang+"/jadawel?"+(++visits)+"#live/"+id);
    await plant(page,id,target,[{cell:"c:6:8",value:"=7+9",refused:"changed"}]);
    await beCalled("erin");
    await visit();
    await saved(page);
    await plant(page,id,target,[{cell:"c:7:8",value:"=8+9",refused:"changed"}]);
    if(how==="grant") store.envelopes.delete("dave"); else {
      // Nobody is signed in, or there is no answer. Neither says anything about his access.
      delete store.row.policy.grants.dave;
      await page.context().clearCookies();
      await visit();
      await page.locator(".live-message").filter({hasText:/\S/}).waitFor();
      await beCalled("dave");
      await page.route("**/room",route=>route.fulfill({status:503,json:{}}));
      await visit();
      await page.locator(".live-message").filter({hasText:/\S/}).waitFor();
      assert.deepEqual([await told.count(),await left()],[0,2]);
      await page.unroute("**/room");
    }
    await beCalled("dave");
    await visit();
    await told.waitFor();
    if(how==="grant") await saved(page);
    // Only his has gone. Hers is there when she is back.
    assert.equal(await left(),1);
    await beCalled("erin");
    await visit();
    await refusal(page,ar).box.getByText("=8+9",{exact:true}).waitFor();
    assert.deepEqual([await told.count(),await left()],[0,1]);
    await well(first,page);
  });

  for(const lang of ["en","ar"]) await t.test("versions and conflicts are decided by the account that is here, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:alice,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    // Two editors whose providers call them the same.
    for(const name of ["dave","erin"]) server.grant(id,name,"editor");
    server.namesakes("dave","erin");
    const page=await person("dave",lang,"jadawel","#live/"+id);
    await saved(page);
    const cell=(p:Page,at:string)=>p.locator('[data-cell="'+at+'"]');
    const put=async(p:Page,at:string,text:string)=>{ await cell(p,at).click(); await p.keyboard.type(text); await p.keyboard.press("Enter"); };
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const history=page.getByRole("dialog",{name:ar?"سجل الإصدارات":"Version history",exact:true}), look=button(page,ar?"سجل الإصدارات":"Version history");
    const card=page.getByRole("region",{name:ar?/^تغيّرت الخلية/:/^Cell .* changed$/});
    const stored=()=>JSON.stringify([store.row.rev,store.entries.length,store.versionRows.filter((v:any)=>v.label)]);
    /** The other one signs in right before this is pressed. Nothing happens, and the page goes. */
    const refused=async(press:()=>Promise<void>)=>{
      const before=stored();
      await beCalled("erin");
      await press();
      await page.locator(".live-message").filter({hasText:ar?"سُجّل الدخول الآن بحساب آخر.":"Another account is signed in now."}).waitFor();
      assert.equal(stored(),before);
      assert.equal(await page.locator("[data-cell]").count(),0);
      await history.waitFor({state:"detached"});
    };
    const again=async()=>{
      await beCalled("dave");
      await button(page,ar?"فتح المستند من جديد":"Open the document again").click();
      await saved(page);
    };
    await put(page,"1,8","first");
    await saved(page);

    const name=history.getByLabel(ar?"اسم هذا الإصدار":"Name this version"), save=history.getByRole("button",{name:ar?"حفظ":"Save",exact:true});
    await look.click();
    await name.fill("Draft");
    await refused(()=>save.click());
    await again();
    await look.click();
    await name.fill("Draft");
    await save.click();
    await history.getByRole("button",{name:/^Draft/}).waitFor();
    assert.deepEqual(store.versionRows.filter((v:any)=>v.label).map(({label,subject}:any)=>[label,subject]),[["Draft","dave"]]);

    const original=history.getByRole("button",{name:ar?/^النسخة الأولى/:/^Original/}), restore=history.getByRole("button",{name:ar?"استعادة":"Restore",exact:true});
    await original.click();
    await restore.waitFor();
    await refused(()=>restore.click());
    await again();
    await look.click();
    await original.click();
    await restore.click();
    await page.getByRole("status").getByText(ar?"استُعيد الإصدار":"Version restored",{exact:true}).waitFor();
    assert.equal(store.entries.at(-1).subject,"dave");

    server.offline("alice");
    await alice.locator('output[data-state="offline"]').waitFor();
    await put(alice,"2,8","=1+1");
    await page.waitForTimeout(5);
    await put(page,"2,8","=2+2");
    await saved(page);
    server.online("alice");
    await alice.evaluate(()=>window.dispatchEvent(new Event("online")));
    await saved(alice);
    const contested=cell(page,"2,8").and(page.locator(".sheet-cell-conflict")), keep=card.getByRole("button",{name:ar?"إبقاء الحالية":"Keep current",exact:true});
    await contested.waitFor();
    // An edit that has not arrived yet is not lost with it.
    await page.evaluate(()=>{ (globalThis as any).send=WebSocket.prototype.send; WebSocket.prototype.send=()=>{}; });
    await put(page,"0,8","77");
    await t.waitFor(async()=>assert.equal((await kept(page)).length,1));
    await cell(page,"2,8").click();
    await keep.waitFor();
    await refused(()=>keep.click());
    assert.equal((await kept(page)).length,1);
    await page.evaluate(()=>{ WebSocket.prototype.send=(globalThis as any).send; });
    await again();
    await cell(alice,"0,8").getByText("77",{exact:true}).waitFor();
    await contested.waitFor();
    await cell(page,"2,8").click();
    await keep.click();
    for(const p of [alice,page]) await p.waitForFunction(()=>!document.querySelector(".sheet-cell-conflict"));
    assert.equal(store.entries.at(-1).subject,"dave");
    await well(alice,page);
  });

  for(const lang of ["en","ar"]) await t.test("the side panel shares for the account that opened the document, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx")), {store,sockets}=server.rooms.get(id);
    await first.close();
    // Erin is called the same by another provider, and may edit this document herself.
    server.grant(id,"erin","editor");
    server.grant(id,"dora","viewer");
    server.namesakes("alice","erin");
    const page=await person("alice",lang,"nosos","#live/"+id);
    await saved(page);
    const words=ar?{room:"الغرفة",people:"الأشخاص",invites:"دعوة",account:"معرّف الحساب",invite:"دعوة",invited:"أُنشئت الدعوة",link:"إنشاء رابط عرض",linked:"أُنشئ رابط العرض",
      unlink:"إلغاء الرابط",revoke:"إلغاء الصلاحية",revoked:"أُلغيت الصلاحية",stop:"حفظ وإيقاف المشاركة",sure:"لديّ الملف. أوقف المشاركة",other:"سُجّل الدخول الآن بحساب آخر.",again:"فتح المستند من جديد"}:
      {room:"Room",people:"People",invites:"Invite",account:"Account ID",invite:"Invite",invited:"Invite created",link:"Create view link",linked:"View link created",
      unlink:"Revoke link",revoke:"Revoke access",revoked:"Access revoked",stop:"Save and stop sharing",sure:"I have the file. Stop sharing",other:"Another account is signed in now.",again:"Open the document again"};
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const given=()=>JSON.stringify([store.row.policy,store.events.length,store.trash]), policy=()=>store.row.policy;
    const pane=page.getByRole("tabpanel"), address=page.locator('dialog input[type="url"]'), line=page.locator(".live-message");
    /** The document is gone, and the only thing that is said is why, with the way back. */
    const closed=async()=>{
      await line.filter({hasText:words.other}).waitFor();
      await button(page,words.again).waitFor();
      assert.equal(await fields(page).count(),0);
      assert.equal(await address.count(),0);
      for(const word of [words.invited,words.linked,words.revoked]) assert.equal(await page.getByText(word,{exact:true}).count(),0);
    };
    /** The other one signs in right before this is pressed. */
    const refused=async(press:()=>Promise<void>)=>{
      const before=given();
      await beCalled("erin");
      await press();
      await closed();
      assert.equal(given(),before);
    };
    const again=async()=>{
      await beCalled("alice");
      await button(page,words.again).click();
      await saved(page);
    };
    /** The other one signs in and the connection ends, while something is still awaited. */
    const leave=async()=>{
      await beCalled("erin");
      for(const end of [...sockets] as any[]) if(end.who==="alice") end.ws.close(4003);
      await closed();
    };
    /** Long enough for an answer that is there to be read and shown. */
    const shown=()=>page.evaluate(()=>new Promise<void>(done=>setTimeout(done,200)));
    const invite=async()=>{ await tab(page,words.invites).click(); await pane.getByLabel(words.account).fill("carol"); await button(page,words.invite).click(); };
    const revoke=async(name:string)=>{ await tab(page,words.people).click(); await pane.getByLabel(words.account).fill(name); await button(page,words.revoke).click(); };
    const link=async()=>{ await tab(page,words.invites).click(); await button(page,words.link).click(); };

    // An edit that has not arrived yet is not lost with the refusal.
    await page.evaluate(()=>{ (globalThis as any).send=WebSocket.prototype.send; WebSocket.prototype.send=()=>{}; });
    await fields(page).first().focus();
    await page.keyboard.type("x");
    await t.waitFor(async()=>assert.equal((await kept(page)).length,1));
    await refused(invite);
    assert.equal((await kept(page)).length,1);
    await page.evaluate(()=>{ WebSocket.prototype.send=(globalThis as any).send; });
    await again();
    await t.waitFor(async()=>assert.equal((await kept(page)).length,0));
    await invite();
    await page.getByText(words.invited,{exact:true}).waitFor();
    assert.deepEqual([policy().grants.carol.role,store.events.at(-1).actor],["viewer","alice"]);

    await refused(link);
    await again();
    await link();
    await page.getByText(words.linked,{exact:true}).waitFor();
    assert.match(await address.inputValue(),/\/s\/[0-9a-f]+$/);
    await refused(()=>button(page,words.unlink).click());
    await again();
    await link();
    await page.getByText(words.linked,{exact:true}).waitFor();
    assert.equal(Object.keys(policy().links).length,2);
    await button(page,words.unlink).click();
    await button(page,words.unlink).waitFor({state:"detached"});
    assert.equal(Object.keys(policy().links).length,1);

    await refused(()=>revoke("carol"));
    await again();
    await revoke("carol");
    await line.getByText(words.revoked).waitFor();
    assert.equal(policy().grants.carol,undefined);
    // Done for the owner, and answered when somebody else is here: it is not said to them.
    await page.evaluate(()=>{
      const real=globalThis.fetch;
      globalThis.fetch=async(...request)=>{
        const answer=await real(...request);
        if(!String(request[0]).endsWith("/revoke")) return answer;
        globalThis.fetch=real;
        await new Promise<void>(go=>{ (globalThis as any).answer=go; });
        return answer;
      };
    });
    await revoke("dora");
    await page.waitForFunction(()=>(globalThis as any).answer);
    assert.equal(policy().grants.dora,undefined);
    await leave();
    await page.evaluate(()=>(globalThis as any).answer());
    await shown();
    await closed();
    await again();

    // The same while the owner is still choosing where to save the file.
    await page.evaluate(()=>{ (window as any).showSaveFilePicker=()=>new Promise(go=>{ (globalThis as any).choose=()=>go({}); }); });
    const before=given();
    await tab(page,words.room).click();
    await button(page,words.stop).click();
    await page.waitForFunction(()=>(globalThis as any).choose);
    await leave();
    await page.evaluate(()=>(globalThis as any).choose());
    await shown();
    await closed();
    assert.equal(given(),before);
    await again();

    // Somebody writes while the owner chooses, or after the copy was saved. That is not in the copy.
    server.grant(id,"bob","editor");
    const bob=await person("bob","en","nosos","#live/"+id), late=line.filter({hasText:ar?"تغيّر المستند في هذه الأثناء.":"The document changed meanwhile."});
    const write=async(who:Page)=>{ await fields(who).first().focus(); await who.keyboard.press("End"); await who.keyboard.type("y"); };
    const revised=async()=>{ const {rev}=store.row; await write(bob); await saved(bob); await t.waitFor(()=>assert.ok(store.row.rev>rev)); await same(server,id,[page,bob]); };
    const mute=()=>page.evaluate(()=>{ (globalThis as any).send=WebSocket.prototype.send; WebSocket.prototype.send=()=>{}; });
    const unsent=async()=>{ await mute(); await write(page); await t.waitFor(async()=>assert.equal((await kept(page)).length,1)); };
    /** What was not sent goes out with the next connection. */
    const sent=async()=>{
      await page.evaluate(()=>{ WebSocket.prototype.send=(globalThis as any).send; });
      for(const end of [...sockets] as any[]) if(end.who==="alice") end.ws.close(1001);
      await t.waitFor(async()=>assert.equal((await kept(page)).length,0));
      await same(server,id,[page,bob]);
    };
    const rules=given();
    for(const change of [revised,unsent]) {
      await page.evaluate(()=>{
        const state=globalThis as any;
        state.choose=null;
        let file=new Uint8Array();
        const handle={createWritable:async()=>({write:async(bytes:Uint8Array)=>{ file=bytes.slice(); },close:async()=>{}}),getFile:async()=>new Blob([file])};
        (window as any).showSaveFilePicker=()=>new Promise(go=>{ state.choose=()=>go(handle); });
      });
      await tab(page,words.room).click();
      await button(page,words.stop).click();
      await page.waitForFunction(()=>(globalThis as any).choose);
      await change();
      await page.evaluate(()=>(globalThis as any).choose());
      await late.waitFor();
      assert.equal(given(),rules);
      if(change===unsent) await sent();
    }

    await allowDownloads(page);
    const sure=button(page,words.sure);
    const stop=async()=>{
      await tab(page,words.room).click();
      const saving=page.waitForEvent("download");
      await button(page,words.stop).click();
      await saving;
      await sure.waitFor();
    };
    for(const change of [revised,unsent]) {
      await stop();
      await change();
      await sure.click();
      await late.waitFor();
      assert.equal(given(),rules);
      if(change===unsent) await sent();
    }
    await stop();
    await refused(()=>sure.click());
    assert.equal(await sure.count(),0);
    await again();
    await stop();
    await sure.click();
    await page.locator('output[data-state="revoked"]').waitFor();
    assert.deepEqual([policy().stopped,store.trash,store.events.at(-1).actor],[true,true,"alice"]);
    await well(page,bob);
  });

  for(const lang of ["en","ar"]) await t.test("sharing ends only when nothing that waits would be lost, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx")), {store,sockets}=server.rooms.get(id);
    await first.close();
    server.grant(id,"dave","commenter");
    const page=await person("dave",lang,"nosos","#live/"+id), threads=()=>server.stored(id).threads();
    await saved(page);
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true}), card=page.getByRole("region",{name:ar?"عمل لم يُرسل في علامة التبويب هذه":"Unsent work in this tab"});
    const open=button(page,ar?"فتح المستند من جديد":"Open the document again"), sendNow=card.getByRole("button",{name:ar?"إرسال الآن":"Send now"});
    const write=async(text:string)=>{
      await tab(page,ar?"الغرفة":"Room").click();
      await fields(page).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });
      await comment.fill(text);
      await button(page,ar?"تعليق":"Comment").click();
      await t.waitFor(async()=>assert.equal(await comment.inputValue(),""));
    };
    let files=0;
    page.on("download",()=>{ files++; });
    const press=async()=>{ await tab(page,ar?"الغرفة":"Room").click(); await button(page,ar?"حفظ وإيقاف المشاركة":"Save and stop sharing").click(); };
    const goesOn=()=>assert.deepEqual([!!store.row.policy.stopped,!!store.trash],[false,false]);
    const sure=button(page,ar?"لديّ الملف. أوقف المشاركة":"I have the file. Stop sharing");

    // The tab still has a comment of Dave when the owner opens the document there.
    server.offline("dave");
    await page.locator('output[data-state="offline"]').waitFor();
    await write("canary of dave");
    server.signOut("dave");
    server.online("dave");
    await page.evaluate(()=>window.dispatchEvent(new Event("online")));
    await card.getByText(ar?"لم تُرسل: 1.":"were not sent: 1.").waitFor();
    server.signIn("dave");
    await beCalled("alice");
    await open.click();
    await saved(page);
    await allowDownloads(page);
    await press();
    await said("This tab keeps unsent work of another account","تحتفظ علامة التبويب هذه بعمل لم يُرسل لحساب آخر");
    await concealed(page);
    goesOn();
    await beCalled("dave");
    await card.getByRole("button",{name:ar?"تجاهل":"Discard",exact:true}).click();
    await page.getByRole("dialog",{name:ar?"هل تريد تجاهل هذه التعديلات؟":"Discard these edits?"}).getByRole("button",{name:ar?"تجاهل":"Discard",exact:true}).click();
    await card.waitFor({state:"detached"});
    await beCalled("alice");

    // Another tab of the owner has an edit that the room does not have.
    const second=await page.context().newPage();
    await second.goto(server.origin+"/"+lang+"/nosos#live/"+id);
    await saved(second);
    await second.evaluate(()=>{ (globalThis as any).send=WebSocket.prototype.send; WebSocket.prototype.send=()=>{}; });
    await fields(second).first().focus();
    await second.keyboard.type("x");
    await t.waitFor(async()=>assert.equal((await kept(second)).length,1));
    await press();
    await said("Another tab of this browser has edits","في علامة تبويب أخرى من هذا المتصفح تعديلات");
    goesOn();
    assert.equal((await kept(second)).length,1);
    await second.evaluate(()=>{ WebSocket.prototype.send=(globalThis as any).send; });
    for(const end of [...sockets] as any[]) end.ws.close(1001);
    await t.waitFor(async()=>assert.equal((await kept(second)).length,0));
    await same(server,id,[page,second]);
    await second.close();

    // It reads "Saved", and a comment waits. The file would not have it.
    server.older(true);
    await page.reload();
    await saved(page);
    await allowDownloads(page);
    server.comments("refused");
    await write("waits before");
    await sendNow.waitFor();
    await saved(page);
    await press();
    await said("Some of your work was not sent","بعض عملك لم يُرسل");
    goesOn();
    assert.equal(files,0);
    const deliver=async(count:number)=>{
      server.comments("");
      await sendNow.click();
      await card.waitFor({state:"detached"});
      await t.waitFor(()=>assert.equal(threads().length,count));
      await same(server,id,[page]);
    };
    await deliver(1);

    // One that begins to wait while the owner chooses where the file goes.
    await page.evaluate(()=>{
      const state=globalThis as any;
      let file=new Uint8Array();
      const handle={createWritable:async()=>({write:async(bytes:Uint8Array)=>{ file=bytes.slice(); },close:async()=>{}}),getFile:async()=>new Blob([file])};
      (window as any).showSaveFilePicker=()=>new Promise(go=>{ state.choose=()=>go(handle); });
    });
    await press();
    await page.waitForFunction(()=>(globalThis as any).choose);
    server.comments("refused");
    await write("waits meanwhile");
    await sendNow.waitFor();
    await page.evaluate(()=>(globalThis as any).choose());
    await said("Some of your work was not sent","بعض عملك لم يُرسل");
    goesOn();
    await deliver(2);

    // Words that were not sent at all, after the file is there.
    await allowDownloads(page);
    await press();
    await sure.waitFor();
    await comment.fill("a draft");
    await sure.click();
    await said("Send or clear the comment you are writing, then stop sharing.","أرسل التعليق الذي تكتبه أو امسحه، ثم أوقف المشاركة.");
    goesOn();
    assert.equal(await comment.inputValue(),"a draft");
    await comment.fill("");

    // Nothing waits. From the last look until the answer nothing can begin, and then it is over.
    await press();
    await sure.waitFor();
    await holdAnswer(page,"/room");
    await sure.click();
    await answerHeld(page);
    const shut=()=>page.evaluate(()=>[...document.querySelectorAll("dialog .live-content,dialog aside,dialog .live-head-tools > *")].every(el=>(el as HTMLElement).inert));
    assert.equal(await shut(),true);
    goesOn();
    await giveAnswer(page);
    await page.locator('output[data-state="revoked"]').waitFor();
    assert.deepEqual([store.row.policy.stopped,store.trash,threads().length],[true,true,2]);
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("no tab of the browser loses what it writes while sharing ends, in "+lang,{timeout:240000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx")), {store,sockets}=server.rooms.get(id);
    const {page:elsewhere,id:other}=await share("nosos",fixture("Loom Yard.docx"));
    await first.close();
    await elsewhere.close();
    const path=(id:string)=>server.origin+"/"+lang+"/nosos#live/"+id;
    const page=await person("alice",lang,"nosos","#live/"+id), second=await page.context().newPage();
    second.setDefaultTimeout(15000);
    await second.goto(path(id));
    await same(server,id,[page,second]);
    await allowDownloads(page);
    const said=(page:Page,en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const tabs=()=>said(page,"Another tab of this browser has edits","في علامة تبويب أخرى من هذا المتصفح تعديلات");
    const sure=button(page,ar?"لديّ الملف. أوقف المشاركة":"I have the file. Stop sharing");
    const press=async()=>{ await tab(page,ar?"الغرفة":"Room").click(); await button(page,ar?"حفظ وإيقاف المشاركة":"Save and stop sharing").click(); await sure.waitFor(); };
    const goesOn=()=>assert.deepEqual([!!store.row.policy.stopped,!!store.trash],[false,false]);
    const shut=(page:Page)=>page.evaluate(()=>(document.querySelector("dialog .live-content") as HTMLElement).inert);
    /** The request is refused, or done, and the answer waits until the test gives it. */
    const hold=(status:number)=>page.evaluate(status=>{
      const real=globalThis.fetch, state=globalThis as any;
      state.answer=null;
      globalThis.fetch=async(...request)=>{
        if(!String(request[0]).endsWith("/stop")) return real(...request);
        globalThis.fetch=real;
        const answer=status?Response.json({error:"busy"},{status}):await real(...request);
        await new Promise<void>(go=>{ state.answer=go; });
        return answer;
      };
    },status);
    /** The keyboard, and a change of the field that nobody asked about. */
    const tries=async(page:Page)=>{
      await page.bringToFront();
      await fields(page).first().evaluate((area:HTMLTextAreaElement)=>area.focus());
      await page.keyboard.type("lost");
      await fields(page).first().evaluate((area:HTMLTextAreaElement)=>{ area.value+="lost"; area.dispatchEvent(new Event("input",{bubbles:true})); });
      await page.waitForTimeout(200);
      assert.equal((await kept(page)).length,0);
    };

    // Another tab writes after the first look, and the room does not hear of it.
    await press();
    await second.evaluate(()=>{ (globalThis as any).send=WebSocket.prototype.send; WebSocket.prototype.send=()=>{}; });
    await fields(second).first().focus();
    await second.keyboard.type("x");
    await t.waitFor(async()=>assert.equal((await kept(second)).length,1));
    await sure.click();
    await tabs();
    goesOn();
    assert.deepEqual([await shut(page),await shut(second),(await kept(second)).length],[false,false,1]);
    await second.evaluate(()=>{ WebSocket.prototype.send=(globalThis as any).send; });
    for(const end of [...sockets] as any[]) end.ws.close(1001);
    await t.waitFor(async()=>assert.equal((await kept(second)).length,0));
    await same(server,id,[page,second]);

    // Words that only that page has.
    const comment=second.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true});
    await press();
    await comment.fill("a draft");
    await sure.click();
    await tabs();
    goesOn();
    assert.equal(await comment.inputValue(),"a draft");
    await comment.fill("");

    // It is asked, and has no answer yet. That tab can write nothing, and other documents are as always.
    await press();
    await hold(503);
    await sure.click();
    await answerHeld(page);
    const waits=(page:Page)=>said(page,"Sharing of this document is being ended in another tab.","يجري إيقاف مشاركة هذا المستند في علامة تبويب أخرى.");
    await waits(second);
    assert.equal(await shut(second),true);
    const now=await texts(second), rev=store.row.rev;
    await tries(second);
    assert.deepEqual(await texts(second),now);
    const open=async(id:string)=>{ const made=await page.context().newPage(); made.setDefaultTimeout(15000); await made.goto(path(id)); return made; };
    const aside=await open(other);
    await saved(aside);
    await fields(aside).first().fill("Another document");
    assert.equal((await same(server,other,[aside]))[0],"Another document");
    await aside.close();
    // Whoever opens this one meanwhile waits for the answer as well.
    const third=await open(id);
    await waits(third);
    assert.equal(await fields(third).count(),0);
    await giveAnswer(page);
    for(const open of [page,second]) await open.waitForFunction(()=>!(document.querySelector("dialog .live-content") as HTMLElement).inert);
    await saved(third);
    goesOn();
    assert.equal(store.row.rev,rev);
    await second.bringToFront();
    await fields(second).first().focus();
    await second.keyboard.type("y");
    await t.waitFor(()=>assert.equal(store.row.rev,rev+1));
    await same(server,id,[page,second,third]);
    await third.close();

    // It is done, and no connection has heard of it. Nobody writes what would be in no file.
    const closes:(()=>void)[]=[];
    for(const end of [...sockets] as any[]) { const {close}=end; end.close=(...why:any[])=>{ closes.push(()=>close(...why)); }; }
    await page.bringToFront();
    await press();
    await hold(0);
    await sure.click();
    await answerHeld(page);
    await t.waitFor(()=>assert.deepEqual([store.row.policy.stopped,store.trash],[true,true]));
    await waits(second);
    const last=store.entries.length;
    await tries(second);
    await giveAnswer(page);
    for(const open of [page,second]) await open.locator('output[data-state="revoked"]').waitFor();
    assert.ok(closes.length>0);
    for(const open of [page,second]) {
      await tries(open);
      assert.ok(await fields(open).evaluateAll(areas=>areas.every(area=>(area as HTMLTextAreaElement).readOnly)));
    }
    assert.equal(store.entries.length,last);
    for(const close of closes) close();
    await well(page,second);
  });

  for(const lang of ["en","ar"]) await t.test("sharing goes on while a tab does not answer, and nobody writes before a lost answer is known, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx")), {store}=server.rooms.get(id);
    await first.close();
    const page=await person("alice",lang,"nosos","#live/"+id), second=await page.context().newPage();
    await second.addInitScript(()=>{ (globalThis as any).BroadcastChannel=undefined; });
    await second.goto(server.origin+"/"+lang+"/nosos#live/"+id);
    await same(server,id,[page,second]);
    await allowDownloads(page);
    const said=(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const sure=button(page,ar?"لديّ الملف. أوقف المشاركة":"I have the file. Stop sharing");
    const press=async()=>{ await tab(page,ar?"الغرفة":"Room").click(); await button(page,ar?"حفظ وإيقاف المشاركة":"Save and stop sharing").click(); await sure.waitFor(); };
    await press();
    await sure.click();
    await said("does not answer. Close that tab","لا تستجيب. أغلقها");
    assert.equal(!!store.row.policy.stopped,false);
    await fields(second).first().fill("It can still write");
    assert.equal((await same(server,id,[page,second]))[0],"It can still write");
    await second.close();

    // The room has done it, the answer is lost, and for a while nobody can tell.
    await press();
    for(const end of [...server.rooms.get(id).sockets] as any[]) end.close=()=>{};
    let asked=0;
    await page.route("**/v1/live/"+id+"/room",route=>{ asked++; return route.fulfill({status:503,json:{}}); },{times:2});
    await page.evaluate(()=>{
      const real=globalThis.fetch;
      globalThis.fetch=async(...request)=>{
        if(!String(request[0]).endsWith("/stop")) return real(...request);
        globalThis.fetch=real;
        await real(...request);
        throw new TypeError("lost");
      };
    });
    await sure.click();
    await said("Checking whether this document is still shared.","جارٍ التحقق مما إذا كانت مشاركة هذا المستند مستمرة.");
    assert.equal(await page.evaluate(()=>(document.querySelector("dialog .live-content") as HTMLElement).inert),true);
    await page.locator('output[data-state="revoked"]').waitFor();
    assert.deepEqual([asked,store.row.policy.stopped,(await kept(page)).length],[2,true,0]);
    await well(page);
  });

  /** The documents that tabs of this browser may write in, and how they hold them. */
  const writing=(page:Page)=>page.evaluate(async()=>(await navigator.locks.query()).held!.filter(({name})=>name!.startsWith("live-write-")).map(({name,mode})=>name!.slice(11)+" "+mode).sort());
  const shut=(page:Page)=>page.evaluate(()=>(document.querySelector("dialog .live-content") as HTMLElement).inert);
  const unlocked=(page:Page)=>page.waitForFunction(()=>!(document.querySelector("dialog .live-content") as HTMLElement).inert);
  const stopping=(page:Page,ar:boolean)=>{
    const sure=button(page,ar?"لديّ الملف. أوقف المشاركة":"I have the file. Stop sharing");
    return {sure,
      said:(en:string,arabic:string)=>page.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor(),
      save:async()=>{ await page.bringToFront(); await tab(page,ar?"الغرفة":"Room").click(); await button(page,ar?"حفظ وإيقاف المشاركة":"Save and stop sharing").click(); },
      press:async()=>{ await page.bringToFront(); await tab(page,ar?"الغرفة":"Room").click(); await button(page,ar?"حفظ وإيقاف المشاركة":"Save and stop sharing").click(); await sure.waitFor(); },
      /** The next request to stop waits for the test. Then the room gets it, or this refusal is the answer. */
      hold:(refusal?:[string,number])=>page.evaluate(refusal=>{
        const real=globalThis.fetch, state=globalThis as any;
        state.answer=null;
        globalThis.fetch=async(...request)=>{
          if(!String(request[0]).endsWith("/stop")) return real(...request);
          globalThis.fetch=real;
          await new Promise<void>(go=>{ state.answer=go; });
          return refusal?Response.json({error:refusal[0]},{status:refusal[1] as number}):real(...request);
        };
      },refusal)};
  };

  for(const lang of ["en","ar"]) await t.test("an answer about an earlier attempt opens nothing while sharing is being ended again, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx")), {store}=server.rooms.get(id);
    await first.close();
    const page=await person("alice",lang,"nosos","#live/"+id), second=await page.context().newPage();
    second.setDefaultTimeout(15000);
    await second.goto(server.origin+"/"+lang+"/nosos#live/"+id);
    await same(server,id,[page,second]);
    await allowDownloads(page);
    const {sure,press,hold}=stopping(page,ar);
    assert.deepEqual(await writing(page),[id+" shared",id+" shared"]);

    // Nobody knows what came of the first one. The other tab asks the room, and that takes long.
    await holdAnswer(second,"/room");
    await press();
    await hold(["busy",503]);
    await sure.click();
    await answerHeld(page);
    await giveAnswer(page);
    await answerHeld(second);
    await unlocked(page);
    assert.equal(await shut(second),true);

    // The second one has the document alone when that answer comes.
    await press();
    await hold();
    await sure.click();
    await answerHeld(page);
    assert.deepEqual(await writing(page),[id+" exclusive"]);
    const now=await texts(second), last=store.entries.length;
    await giveAnswer(second);
    await second.waitForTimeout(500);
    assert.equal(await shut(second),true);
    await second.bringToFront();
    await fields(second).first().evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.value+="lost"; area.dispatchEvent(new Event("input",{bubbles:true})); });
    await second.keyboard.type("lost");
    await second.waitForTimeout(200);
    assert.deepEqual([await texts(second),(await kept(second)).length,store.entries.length],[now,0,last]);
    assert.deepEqual(await writing(page),[id+" exclusive"]);
    await giveAnswer(page);
    for(const open of [page,second]) await open.locator('output[data-state="revoked"]').waitFor();
    assert.deepEqual([store.row.policy.stopped,store.entries.length],[true,last]);
    await t.waitFor(async()=>assert.deepEqual(await writing(page),[]));
    await well(page,second);
  });

  for(const lang of ["en","ar"]) for(const full of [false,true]) await t.test("sharing is not ended while work that is left behind is put away"+(full?", nor when the device does not take it":"")+", in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-ar-light.xlsx")), {store}=server.rooms.get(id);
    await first.close();
    server.grant(id,"erin","editor");
    const page=await person("alice",lang,"jadawel","#live/"+id), second=await page.context().newPage();
    second.setDefaultTimeout(15000);
    await second.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
    for(const open of [page,second]) await saved(open);
    await allowDownloads(second);
    const become=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const {sure,save,press,said}=stopping(second,ar), here=stopping(page,ar).said;
    const refused=()=>said("Another tab of this browser has edits","في علامة تبويب أخرى من هذا المتصفح تعديلات");
    const out=button(page,ar?"تسجيل الخروج":"Sign out"), card=page.getByRole("region",{name:ar?"عمل لم يُرسل في علامة التبويب هذه":"Unsent work in this tab"});
    const open=()=>!store.row.policy.stopped;
    let logouts=0;
    page.on("request",req=>{ if(req.url().endsWith("/v1/live/signout")) logouts++; });

    // Erin leaves what Alice has typed. The device takes long to store it, or does not take it at all.
    await page.evaluate(full=>{
      const encrypt=SubtleCrypto.prototype.encrypt, add=IDBObjectStore.prototype.add, state=globalThis as any, gate=new Promise<void>(go=>{ state.release=go; });
      state.full=full;
      SubtleCrypto.prototype.encrypt=async function(...args){ state.writing=true; await gate; return encrypt.apply(this,args); };
      IDBObjectStore.prototype.add=function(...args){
        if(this.name==="edits" && state.full) throw new DOMException("full","QuotaExceededError");
        return add.apply(this,args);
      };
    },full);
    await page.bringToFront();
    await page.locator('td[data-cell="40,7"]').click();
    await page.keyboard.press("5");
    await become("erin");
    await out.click();
    await here("Sign in with the account that wrote this","سجّل الدخول بالحساب الذي كتب هذا");
    await button(page,ar?"اتركها دون إرسال وسجّل الخروج":"Leave them unsent and sign out").click();
    await page.waitForFunction(()=>(globalThis as any).writing);
    await become("alice");

    // Nobody signs out a second time, and nothing else can be used. The button keeps its place.
    assert.deepEqual([await shut(page),await out.getAttribute("aria-disabled"),await warns(page),(await kept(page)).length],[true,"true",true,0]);
    await out.focus();
    await page.keyboard.press("Enter");
    await out.evaluate((el:HTMLElement)=>el.click());
    await page.waitForTimeout(300);
    assert.equal(logouts,0);
    assert.equal(await out.evaluate(el=>el===document.activeElement),true);
    assert.deepEqual(await writing(page),[id+" shared",id+" shared"]);

    // Nor does the other tab get the document for itself, which finds nothing on the device yet.
    await press();
    await sure.click();
    await refused();
    assert.deepEqual([open(),store.entries.length],[true,0]);

    // Now the device has it, or this tab shows that it has it alone. The other one still may not.
    await page.evaluate(()=>(globalThis as any).release());
    await here("The document changed meanwhile.","تغيّر المستند في هذه الأثناء.");
    assert.deepEqual([(await kept(page)).length,await card.count(),await warns(page),logouts],full?[0,1,true,0]:[1,0,false,0]);
    assert.equal((await writing(page)).length,full?2:1);
    if(full) { await press(); await sure.click(); } else await save();
    await refused();
    assert.deepEqual([open(),store.entries.length],[true,0]);

    // Alice opens it again, and the room gets what she wrote. Then nothing is in the way.
    await page.evaluate(()=>{ (globalThis as any).full=false; });
    await page.bringToFront();
    await button(page,ar?"فتح المستند من جديد":"Open the document again").click();
    await saved(page);
    await t.waitFor(async()=>assert.equal(store.entries.length,1));
    assert.ok(server.stored(id).list().some(({attrs}:any)=>attrs?.["c:40:7"]==="5"));
    await t.waitFor(async()=>assert.deepEqual([(await kept(page)).length,await card.count()],[0,0]));
    await saved(second);
    await press();
    await sure.click();
    for(const tab of [page,second]) await tab.locator('output[data-state="revoked"]').waitFor();
    assert.equal(open(),false);
    await well(page,second);
  });

  for(const lang of ["en","ar"]) await t.test("editing goes on without the room when nothing was ended, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx")), {store}=server.rooms.get(id);
    await first.close();
    const page=await person("alice",lang,"nosos","#live/"+id), second=await page.context().newPage(), third=await page.context().newPage();
    for(const open of [second,third]) {
      open.setDefaultTimeout(15000);
      await open.goto(server.origin+"/"+lang+"/nosos#live/"+id);
    }
    await same(server,id,[page,second,third]);
    await allowDownloads(page);
    const {sure,press,hold,said}=stopping(page,ar);
    let asked=0;
    const silent=()=>page.context().route("**/v1/live/"+id+"/room",route=>{ asked++; return route.abort(); });

    // Another tab refuses, because a word is being composed there. It is neither taken nor ended.
    const before=await texts(third), rev=store.row.rev;
    await press();
    await fields(third).first().evaluate((area:HTMLTextAreaElement)=>{
      area.dispatchEvent(new CompositionEvent("compositionstart",{bubbles:true}));
      area.value+=" کت";
      area.dispatchEvent(new InputEvent("input",{bubbles:true,isComposing:true}));
    });
    await silent();
    await sure.click();
    await said("In another tab of this browser, something was typed","في علامة تبويب أخرى من هذا المتصفح كُتب شيء");
    for(const open of [page,second,third]) await unlocked(open);
    assert.deepEqual([asked,store.row.rev,!!store.row.policy.stopped,(await texts(third))[0]],[0,rev,false,before[0]+" کت"]);
    await fields(third).first().evaluate((area:HTMLTextAreaElement)=>{ area.dispatchEvent(new CompositionEvent("compositionend",{bubbles:true})); });
    await t.waitFor(()=>assert.equal(store.row.rev,rev+1));
    assert.equal((await same(server,id,[page,second,third]))[0],before[0]+" کت");
    await third.close();

    // The room refuses because of the revision, and by the time that is known the network is gone.
    await press();
    await hold(["changed",409]);
    await sure.click();
    await answerHeld(page);
    assert.equal(await shut(second),true);
    // Whoever comes back to the document asks the room as well. Here that waits until the test says so.
    for(const open of [page,second]) await noRetry(open);
    server.offline("alice");
    for(const open of [page,second]) await open.locator('output[data-state="offline"]').waitFor();
    assert.equal(await shut(second),true);
    await giveAnswer(page);
    await said("The document changed meanwhile.","تغيّر المستند في هذه الأثناء.");
    for(const open of [page,second]) await unlocked(open);
    assert.deepEqual([asked,!!store.row.policy.stopped,await writing(page)],[0,false,[id+" shared",id+" shared"]]);
    await second.bringToFront();
    await fields(second).first().fill("Written without a network");
    await t.waitFor(async()=>assert.equal((await kept(second)).length,1));
    await page.context().unroute("**/v1/live/"+id+"/room");
    for(const open of [page,second]) await open.evaluate(()=>(globalThis as any).retry());
    server.online("alice");
    for(const open of [page,second]) await open.evaluate(()=>window.dispatchEvent(new Event("online")));
    await t.waitFor(async()=>assert.equal((await same(server,id,[page,second]))[0],"Written without a network"));
    await well(page,second);
  });

  for(const lang of ["en","ar"]) await t.test("the first character of a cell is not lost when sharing ends, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    await first.close();
    const page=await person("alice",lang,"jadawel","#live/"+id), second=await page.context().newPage();
    second.setDefaultTimeout(15000);
    await second.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
    for(const open of [page,second]) await saved(open);
    await allowDownloads(page);
    const {sure,press,save,said}=stopping(page,ar);
    const cell=(open:Page,at:string)=>open.locator('[data-cell="'+at+'"]'), value=(open:Page)=>open.getByRole("textbox",{name:ar?"قيمة أو صيغة":"Value or formula",exact:true});
    const state=async(open:Page,at:string)=>[await value(open).inputValue(),await cell(open,at).textContent(),store.row.rev,!!store.row.policy.stopped];
    const {rev}=store.row;

    // In the other tab.
    await press();
    await second.bringToFront();
    await cell(second,"2,8").click();
    await second.keyboard.type("7");
    assert.deepEqual(await state(second,"2,8"),["7","",rev,false]);
    await page.bringToFront();
    await sure.click();
    await said("In another tab of this browser, something was typed","في علامة تبويب أخرى من هذا المتصفح كُتب شيء");
    for(const open of [page,second]) await unlocked(open);
    assert.deepEqual(await state(second,"2,8"),["7","",rev,false]);
    await second.bringToFront();
    await value(second).press("Enter");
    for(const open of [page,second]) await cell(open,"2,8").filter({hasText:/^7$/}).waitFor();
    await t.waitFor(()=>assert.equal(store.row.rev,rev+1));
    for(const open of [page,second]) await saved(open);

    // In the tab that stops. It can be left as well.
    await page.bringToFront();
    await cell(page,"3,8").click();
    await page.keyboard.type("7");
    await save();
    await said("Something that you typed in this document was not entered yet.","كتبت شيئًا في هذا المستند ولم تُدخله بعد.");
    assert.deepEqual(await state(page,"3,8"),["7","",rev+1,false]);
    await value(page).press("Escape");
    assert.deepEqual(await state(page,"3,8"),["","",rev+1,false]);

    await press();
    await sure.click();
    for(const open of [page,second]) await open.locator('output[data-state="revoked"]').waitFor();
    assert.equal(store.row.policy.stopped,true);
    await well(page,second);
  });

  for(const lang of ["en","ar"]) await t.test("the end of sharing is asked for once, and the focus stays where it can be used, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx")), {store}=server.rooms.get(id);
    await first.close();
    const page=await person("alice",lang,"nosos","#live/"+id), second=await page.context().newPage();
    second.setDefaultTimeout(15000);
    await second.goto(server.origin+"/"+lang+"/nosos#live/"+id);
    await same(server,id,[page,second]);
    await allowDownloads(page);
    const {sure,press,hold,said}=stopping(page,ar);
    const access=second.getByRole("dialog",{name:ar?"مشاركة هذا المستند":"Share this document",exact:true}), account=access.getByLabel(ar?"معرّف الحساب":"Account ID");
    await button(second,ar?"إدارة الوصول":"Manage access").click();
    await access.getByRole("listitem").first().waitFor();
    await account.fill("bob");

    // Two questions were asked, and both are answered at once. Only one request goes out: the second
    // would reach the room, because just the first one is refused here.
    await press();
    await sure.evaluate(el=>{ (globalThis as any).earlier=el; });
    await press();
    await hold(["busy",503]);
    await sure.evaluate((el:HTMLElement)=>{ el.click(); (globalThis as any).earlier.click(); });
    await answerHeld(page);
    await page.waitForTimeout(300);
    assert.deepEqual([await shut(page),await writing(page),!!store.row.policy.stopped],[true,[id+" exclusive"],false]);
    // The window over the other tab is held back as well.
    await second.waitForFunction(()=>(document.querySelector("dialog.live-panel dialog:modal") as HTMLElement).inert);
    await giveAnswer(page);
    for(const open of [page,second]) await unlocked(open);
    await said("That did not work. Try again.","تعذّر إكمال الطلب. أعد المحاولة.");
    await page.waitForTimeout(300);
    assert.deepEqual([!!store.row.policy.stopped,!!store.trash],[false,false]);
    await t.waitFor(async()=>assert.deepEqual(await writing(page),[id+" shared",id+" shared"]),{timeout:10000});
    // The focus is back in that window, and what was typed there is too.
    await t.waitFor(async()=>assert.deepEqual([await account.inputValue(),await account.evaluate(el=>el===document.activeElement && !el.closest("[inert]"))],["bob",true]),{timeout:10000});

    // Now it ends, and that window goes with it. What had the focus is gone, and what it lay over is shut.
    await press();
    await sure.click();
    for(const open of [page,second]) await open.locator('output[data-state="revoked"]').waitFor();
    await access.waitFor({state:"detached"});
    for(const open of [page,second]) await t.waitFor(async()=>assert.deepEqual(await open.evaluate(()=>{
      const at=document.activeElement as HTMLElement, panel=document.querySelector("dialog.live-panel")!;
      return [panel.contains(at),at!==panel && !at.closest("[inert],[hidden]") && !at.matches(":disabled") && at.getClientRects().length>0];
    }),[true,true]),{timeout:10000});
    assert.equal(store.row.policy.stopped,true);
    await well(page,second);
  });

  for(const lang of ["en","ar"]) await t.test("a tab keeps its hold of a document until it is known what it still has of it, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx")), {store,sockets}=server.rooms.get(id);
    await first.close();
    const page=await person("alice",lang,"nosos","#live/"+id);
    await same(server,id,[page]);
    const comment=page.getByPlaceholder(ar?"علّق على التحديد":"Comment on the selection",{exact:true});
    const box=page.getByLabel(ar?"اقتراح كلمات أخرى":"Suggest other words"), suggestion=page.getByLabel(ar?"النص المقترح":"Suggested text");

    // A suggestion that was sent is not there any more, and keeps nobody from anything.
    await fields(page).nth(1).evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(0,4); area.dispatchEvent(new Event("select")); });
    await box.check();
    await suggestion.fill("one");
    await comment.fill("better");
    await button(page,ar?"تعليق":"Comment").click();
    await t.waitFor(()=>assert.equal(server.stored(id).threads().length,1));
    await t.waitFor(async()=>assert.deepEqual([await suggestion.inputValue(),await box.isChecked(),await suggestion.isVisible(),await comment.inputValue(),await warns(page)],["",false,false,"",false]),{timeout:10000});
    assert.equal(server.stored(id).threads()[0].suggestion,"one");

    // The room closes, and it takes a while until it is known why. A draft is in the field all the time.
    await comment.fill("a draft");
    await holdAnswer(page,"/room");
    for(const end of [...sockets] as any[]) end.ws.close(4003);
    await answerHeld(page);
    assert.deepEqual([await writing(page),await warns(page)],[[id+" shared"],true]);
    await giveAnswer(page);
    const again=button(page,ar?"فتح المستند من جديد":"Open the document again");
    await again.waitFor();
    await page.waitForTimeout(200);
    assert.deepEqual([await writing(page),await warns(page)],[[id+" shared"],true]);

    // So another tab cannot end the sharing over it.
    const second=await page.context().newPage();
    second.setDefaultTimeout(15000);
    await second.goto(server.origin+"/"+lang+"/nosos#live/"+id);
    await same(server,id,[second]);
    await allowDownloads(second);
    const {sure,press,said}=stopping(second,ar);
    await press();
    await sure.click();
    await said("Another tab of this browser has edits","في علامة تبويب أخرى من هذا المتصفح تعديلات");
    assert.equal(!!store.row.policy.stopped,false);
    await unlocked(second);
    await page.bringToFront();
    await again.click();
    await same(server,id,[page,second]);
    assert.equal(await comment.inputValue(),"a draft");
    await comment.fill("");
    assert.equal(await warns(page),false);
    await press();
    await sure.click();
    for(const open of [page,second]) await open.locator('output[data-state="revoked"]').waitFor();
    await t.waitFor(async()=>assert.deepEqual(await writing(page),[]),{timeout:10000});
    await well(page,second);
  });

  for(const lang of ["en","ar"]) await t.test("the browser asks before it closes a page with a cell that is not entered, in "+lang,{timeout:60000},async t=>{
    const {share,well}=await setup(t,browser), ar=lang==="ar";
    const {page}=await share("jadawel",fixture(ar?"sales-ar-light.xlsx":"sales-en-light.xlsx"));
    await saved(page);
    const value=page.getByRole("textbox",{name:ar?"قيمة أو صيغة":"Value or formula",exact:true});
    await page.locator('td[data-cell="40,7"]').click();
    assert.equal(await warns(page),false);
    await page.keyboard.press("7");
    assert.deepEqual([await value.inputValue(),await warns(page)],["7",true]);
    await value.press("Escape");
    assert.equal(await warns(page),false);
    await value.focus();
    await value.evaluate(field=>{ field.dispatchEvent(new CompositionEvent("compositionstart",{bubbles:true})); });
    assert.equal(await warns(page),true);
    await value.evaluate(field=>{ field.dispatchEvent(new CompositionEvent("compositionend",{bubbles:true})); });
    assert.equal(await warns(page),false);
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("a tab keeps no hold of documents that it does not have open, in "+lang,{timeout:120000},async t=>{
    const {server,person,well}=await setup(t,browser), ar=lang==="ar";
    const page=await person("alice",lang,"nosos"), file=page.locator('dialog input[type="file"]');
    await page.locator("#liveShare").click();
    await known(page).waitFor();

    // It could not be opened.
    await page.route("**/v1/live/*/room",route=>route.fulfill({status:503,json:{}}),{times:1});
    await file.setInputFiles(fixture("Loom Yard.docx"));
    await page.locator(".live-message").filter({hasText:ar?"تعذّر إكمال الطلب":"That did not work"}).waitFor();
    await t.waitFor(async()=>assert.deepEqual(await writing(page),[]));
    await file.setInputFiles(fixture("Loom Yard.docx"));
    await saved(page);
    const id=/#live\/(.*)/.exec(page.url())![1];
    assert.deepEqual(await writing(page),[id+" shared"]);

    // Signed out, and another document after that.
    await button(page,ar?"تسجيل الخروج":"Sign out").click();
    await page.locator(".live-message").filter({hasText:ar?"سُجّل خروجك من مكتب":"You are signed out of Maktab"}).waitFor();
    assert.deepEqual(await writing(page),[]);
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("nobody stops sharing or signs out before an undoing and what was written over it are settled, in "+lang,{timeout:240000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store,sockets}=server.rooms.get(id);
    await first.close();
    server.grant(id,"bob","editor");
    const [page,bob]=[await person("alice",lang,"jadawel","#live/"+id),await person("bob",lang,"jadawel","#live/"+id)];
    await saved(page); await saved(bob);
    await allowDownloads(page);
    // The way back is there for twelve seconds. Here it stays as long as the test needs it.
    await page.evaluate(()=>{ const real=globalThis.setTimeout; globalThis.setTimeout=((fn:any,ms=0,...rest:any[])=>ms===12000?0:real(fn,ms,...rest)) as any; });
    const cell=(p:Page,at:string)=>p.locator('[data-cell="'+at+'"]'), reads=(p:Page,at:string,text:string)=>cell(p,at).getByText(text,{exact:true}).waitFor();
    const put=async(p:Page,at:string,text:string)=>{ await cell(p,at).click(); await p.keyboard.type(text); await p.keyboard.press("Enter"); };
    const undo=page.locator(".juice-toast").getByRole("button",{name:ar?"تراجع":"Undo",exact:true}), pending=page.locator(".juice-toast").getByText(ar?"سيتم التراجع فور وصول التغيير…":"Undoing as soon as the change is here…",{exact:true});
    const said=(p:Page,en:string,arabic:string)=>p.locator(".live-message").filter({hasText:ar?arabic:en}).waitFor();
    const press=async(p:Page)=>{ await tab(p,ar?"الغرفة":"Room").click(); await button(p,ar?"حفظ وإيقاف المشاركة":"Save and stop sharing").click(); };
    const sure=(p:Page)=>button(p,ar?"لديّ الملف. أوقف المشاركة":"I have the file. Stop sharing"), signOut=(p:Page)=>button(p,ar?"تسجيل الخروج":"Sign out").click();
    const tabs=(p:Page)=>said(p,"Another tab of this browser has edits","في علامة تبويب أخرى من هذا المتصفح تعديلات");
    /** Nothing has ended, and this tab may not end anything yet. */
    const waits=async()=>{
      await press(page);
      await said(page,"The document changed meanwhile. Try again.","تغيّر المستند في هذه الأثناء. أعد المحاولة.");
      await signOut(page);
      await said(page,"The document is not fully saved yet.","لم يكتمل حفظ المستند بعد.");
      goesOn();
    };
    const goesOn=()=>assert.deepEqual([!!store.row.policy.stopped,!!store.trash],[false,false]);
    const open=async()=>{
      const second=await page.context().newPage();
      second.setDefaultTimeout(15000);
      await second.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
      await saved(second);
      await allowDownloads(second);
      return second;
    };
    /** Two formulas for one cell, and Alice puts the one back that lost. Gives the one that had won. */
    const restored=async(at:string,his:string,hers:string,held:boolean)=>{
      server.offline("bob");
      await bob.locator('output[data-state="offline"]').waitFor();
      await put(bob,at,his);
      await page.waitForTimeout(5);
      await put(page,at,hers);
      await saved(page);
      server.online("bob");
      await bob.evaluate(()=>{ window.dispatchEvent(new Event("online")); });
      await saved(bob);
      await cell(page,at).and(page.locator(".sheet-cell-conflict")).waitFor();
      await saved(page);
      const won=(await cell(page,at).textContent())!, lost=won===his?hers:his;
      await cell(page,at).click();
      const arrive=held?late(sockets,"alice"):()=>{};
      await page.getByRole("button",{name:ar?"استعادة الصيغة الأخرى":"Restore other formula",exact:true}).click();
      await undo.waitFor();
      await reads(bob,at,lost);
      if(!held) { await reads(page,at,lost); await saved(page); }
      return {won,arrive};
    };

    // An undoing is asked for and has not got to the room. The other tab was about to stop sharing, and
    // neither the document nor the device says anything of it.
    {
      const {won}=await restored("2,8","=1+1","=2+2",false), second=await open(), {rev}=store.row;
      await press(second);
      await sure(second).waitFor();
      let go!:()=>void;
      const held=new Promise<void>(resolve=>go=resolve);
      await page.route("**/settle",async route=>{ await held; await route.continue(); });
      await undo.click();
      await pending.waitFor();
      await waits();
      await sure(second).click();
      await tabs(second);
      goesOn();
      assert.deepEqual([store.row.rev,(await kept(page)).length],[rev,0]);
      go();
      for(const p of [page,second,bob]) { await reads(p,"2,8",won); await saved(p); }
      await page.unroute("**/settle");
      await second.close();
    }

    // It was undone, and what Alice wrote meanwhile has lost to that. The room has all of it and nothing
    // is left to send, but it cannot be asked to put her words on top. The other tab was open before that,
    // so it knows nothing of it. One that is opened later would ask the room itself.
    const second=await open();
    const {won,arrive}=await restored("3,8","=3+3","=4+4",true);
    for(const text of ["a","b","c"]) await put(bob,"3,9",text);
    await saved(bob);
    await undo.click();
    await pending.waitFor();
    await reads(bob,"3,8",won);
    const {rev}=store.row;
    let asked=0;
    await page.route("**/settle",async route=>{ asked++; await route.abort(); });
    await put(page,"3,8","=7+9");
    await t.waitFor(()=>assert.equal(store.row.rev,rev+1),{timeout:20000});
    arrive();
    await t.waitFor(()=>assert.ok(asked),{timeout:20000});
    await reads(page,"3,8",won);
    await waits();
    await press(second);
    await tabs(second);
    await signOut(second);
    await said(second,"A shared document is open in another tab.","يوجد مستند مشترك مفتوح في علامة تبويب أخرى.");
    goesOn();
    assert.deepEqual([store.row.rev,(await kept(page)).length],[rev+1,1]);

    // The room can be asked again. Then nothing waits any more, and the other tab stops sharing.
    await page.unroute("**/settle");
    for(const p of [page,second,bob]) await t.waitFor(async()=>assert.equal(await cell(p,"3,8").textContent(),"=7+9"),{timeout:40000});
    for(const p of [page,second,bob]) await saved(p);
    await t.waitFor(async()=>assert.deepEqual(await kept(page),[]),{timeout:20000});
    assert.equal(store.row.rev,rev+2);

    // Bob was newer, and what Alice wrote is not applied. Only this device has it, so it is not ended with
    // the sharing from here or from the other tab until she has dismissed it.
    {
      const {won,arrive}=await restored("4,8","=5+5","=6+6",true), {box,says,dismiss}=refusal(page,ar);
      await undo.click();
      await pending.waitFor();
      await reads(bob,"4,8",won);
      const {rev}=store.row;
      await put(page,"4,8","=7+9");
      await t.waitFor(()=>assert.equal(store.row.rev,rev+1),{timeout:20000});
      await put(bob,"4,8","=9+9");
      await saved(bob);
      arrive();
      await says("I5");
      await press(page);
      await said(page,"A change of yours was not applied.","لم يُطبَّق أحد تغييراتك.");
      await saved(second);
      await press(second);
      await tabs(second);
      goesOn();
      await dismiss.click();
      for(const p of [page,second,bob]) { await reads(p,"4,8","=9+9"); await saved(p); }
      assert.deepEqual([store.row.rev,(await kept(page)).length,await box.count()],[rev+2,0,0]);
    }
    await press(second);
    await sure(second).click();
    for(const p of [second,page]) await p.locator('output[data-state="revoked"]').waitFor();
    assert.deepEqual([store.row.policy.stopped,store.trash],[true,true]);
    await well(page,bob,second);
  });

  for(const lang of ["en","ar"]) await t.test("a row that waits for nothing does not keep anybody from ending the sharing, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    await first.close();
    const page=await person("alice",lang,"jadawel","#live/"+id), {box,dismiss}=refusal(page,ar), second=await page.context().newPage();
    await saved(page);
    second.setDefaultTimeout(15000);
    await second.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
    await saved(second);
    await allowDownloads(second);
    const press=async()=>{ await tab(second,ar?"الغرفة":"Room").click(); await button(second,ar?"حفظ وإيقاف المشاركة":"Save and stop sharing").click(); };
    const sure=button(second,ar?"لديّ الملف. أوقف المشاركة":"I have the file. Stop sharing");
    await plant(page,id,server.stored(id).list().find((n:any)=>n.kind==="sheet").id,[{cell:"c:6:8",value:"=7+9",refused:"changed"}],{synced:true});
    await page.reload();
    await box.waitFor();
    // Nobody has decided about it yet, so the other tab has to wait.
    await press();
    await second.locator(".live-message").filter({hasText:ar?"في علامة تبويب أخرى من هذا المتصفح تعديلات":"Another tab of this browser has edits"}).waitFor();
    assert.deepEqual([await sure.count(),!!store.row.policy.stopped],[0,false]);
    // Dismissed, it stays on the device as long as the server's copy of the journal cannot be changed.
    await page.context().route("**/recovery/*",route=>["PUT","DELETE"].includes(route.request().method())?route.fulfill({status:503,json:{}}):route.fallback());
    await dismiss.click();
    await saved(page);
    assert.equal((await kept(page)).length,1);
    await press();
    await sure.click();
    for(const p of [second,page]) await p.locator('output[data-state="revoked"]').waitFor();
    assert.deepEqual([store.row.policy.stopped,store.trash],[true,true]);
    await well(page,second);
  });

  /** Writes in a cell without a connection, and closes the document. */
  const writeAway=async(server:any,page:Page,who:string,at:string,text:string)=>{
    server.offline(who);
    await page.locator('output[data-state="offline"]').waitFor();
    await page.locator('[data-cell="'+at+'"]').click();
    await page.keyboard.type(text);
    await page.keyboard.press("Enter");
    while((await kept(page)).length!==1) await new Promise(go=>setTimeout(go,50));
    const path=await page.evaluate(()=>performance.getEntriesByType("resource").find(e=>e.name.includes("/live-journal."))!.name);
    await page.goto(page.url().replace(/#.*/,"")+"?closed");
    server.online(who);
    return path;
  };

  /** The device loses its rows, and keeps its key. */
  const loseRows=(page:Page)=>page.evaluate(()=>new Promise<void>((ok,fail)=>{
    const opening=indexedDB.open("maktab-live");
    opening.onerror=()=>fail(opening.error);
    opening.onsuccess=()=>{
      const db=opening.result, tx=db.transaction("edits","readwrite");
      tx.objectStore("edits").clear();
      tx.oncomplete=()=>{ db.close(); ok(); };
      tx.onabort=()=>fail(tx.error);
    };
  }));

  for(const lang of ["en","ar"]) for(const what of ["open","unsent"]) await t.test("sharing does not end while work that is "+what+" is only in a copy that cannot be read, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    await first.close();
    const page=await person("alice",lang,"jadawel","#live/"+id), {box,dismiss}=refusal(page,ar), target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id;
    await saved(page);
    const copies=()=>page.evaluate(async id=>(await (await fetch("/v1/live/"+id+"/recovery")).json()).branches.length,id);
    if(what==="open") {
      await plant(page,id,target,[{cell:"c:6:8",value:"=7+9",refused:"changed"}],{synced:true});
      await page.goto(server.origin+"/"+lang+"/jadawel?closed");
    } else {
      const path=await writeAway(server,page,"alice","6,8","only on the server");
      await page.evaluate(async({id,path})=>{
        const {provision}=await import(path), store=await provision(id,await (await fetch("/v1/live/"+id+"/room")).json());
        store.schedule();
        while(!(await (await fetch("/v1/live/"+id+"/recovery")).json()).branches.length) await new Promise(go=>setTimeout(go,50));
        store.close();
      },{id,path});
    }
    // The device loses its rows, and keeps its key.
    await loseRows(page);
    assert.deepEqual([(await kept(page)).length,await copies()],[0,1]);
    const unread=(route:any)=>route.fulfill({status:503,json:{}});
    await page.route("**/recovery",unread);
    await page.goto(server.origin+"/"+lang+"/jadawel?again#live/"+id);
    await saved(page);
    await allowDownloads(page);
    const press=async()=>{ await tab(page,ar?"الغرفة":"Room").click(); await button(page,ar?"حفظ وإيقاف المشاركة":"Save and stop sharing").click(); };
    const sure=button(page,ar?"لديّ الملف. أوقف المشاركة":"I have the file. Stop sharing"), said=(text:string)=>page.locator(".live-message").filter({hasText:text}).waitFor();
    await press();
    await said(ar?"لا يمكن التأكد مما إذا كان الخادم لا يزال يحتفظ بتعديلات من هذا الجهاز":"It cannot be checked whether the server still keeps edits from this device");
    assert.deepEqual([await sure.count(),!!store.row.policy.stopped],[0,false]);
    await page.unroute("**/recovery",unread);
    assert.equal(await copies(),1);
    // Now it can be read, and there is something in it.
    await press();
    await said(ar?"في علامة تبويب أخرى من هذا المتصفح تعديلات":"Another tab of this browser has edits");
    assert.deepEqual([await sure.count(),!!store.row.policy.stopped,(await kept(page)).length],[0,false,1]);
    await page.reload();
    if(what==="open") { await box.waitFor(); await dismiss.click(); }
    await saved(page);
    if(what==="unsent") await t.waitFor(()=>assert.equal(server.stored(id).get(target).attrs["c:6:8"],"only on the server"),{timeout:20000});
    await t.waitFor(async()=>assert.deepEqual([(await kept(page)).length,await copies()],[0,0]),{timeout:20000});
    await allowDownloads(page);
    await press();
    await sure.click();
    await page.locator('output[data-state="revoked"]').waitFor();
    assert.equal(store.row.policy.stopped,true);
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("sharing does not end over work that got to the server after the document was opened here, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    await first.close();
    const page=await person("alice",lang,"jadawel","#live/"+id), {box,dismiss}=refusal(page,ar), target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id;
    await saved(page);
    await allowDownloads(page);
    const {sure,save,press,said}=stopping(page,ar);
    const copies=()=>page.evaluate(async id=>(await (await fetch("/v1/live/"+id+"/recovery")).json()).branches.length,id);
    const state=async()=>[await sure.count(),!!store.row.policy.stopped,(await kept(page)).length];
    // This tab has read the server's copy by now, and there was nothing. Another one leaves something there, and is
    // closed. Then the device loses its rows.
    const leave=async(cell:string)=>{
      const other=await page.context().newPage();
      other.setDefaultTimeout(15000);
      await other.goto(server.origin+"/"+lang+"/jadawel#live/"+id);
      await saved(other);
      await plant(other,id,target,[{cell,value:"=7+9",refused:"changed"}],{synced:true});
      await other.close();
      await loseRows(page);
      assert.deepEqual([(await kept(page)).length,await copies()],[0,1]);
      await page.bringToFront();
    };
    const settle=async()=>{
      await page.reload();
      await box.waitFor();
      await dismiss.click();
      await saved(page);
      await t.waitFor(async()=>assert.deepEqual([(await kept(page)).length,await copies()],[0,0]),{timeout:20000});
      await allowDownloads(page);
    };
    const waits=()=>said("Another tab of this browser has edits","في علامة تبويب أخرى من هذا المتصفح تعديلات");
    const unread=()=>said("It cannot be checked whether the server still keeps edits from this device","لا يمكن التأكد مما إذا كان الخادم لا يزال يحتفظ بتعديلات من هذا الجهاز");

    // Before the question. What is there cannot be read at first.
    await leave("c:6:8");
    const garbled=(route:any)=>route.request().method()==="GET"?route.fulfill({status:200,contentType:"application/octet-stream",body:Buffer.alloc(120,1)}):route.fallback();
    await page.route("**/recovery/*",garbled);
    await save();
    await unread();
    assert.deepEqual([...await state(),await copies()],[0,false,0,1]);
    await page.unroute("**/recovery/*",garbled);
    await save();
    await waits();
    assert.deepEqual(await state(),[0,false,1]);
    await settle();

    // Between the question and the end, it cannot be read, or the answer makes no sense.
    for(const answer of [{status:503,json:{}},{status:200,json:{}},{status:200,json:{branches:[7]}}]) {
      await press();
      let asked=0;
      const broken=(route:any)=>{ asked++; return route.fulfill(answer); };
      await page.route("**/recovery",broken);
      await sure.click();
      await unread();
      await unlocked(page);
      assert.deepEqual([asked>0,...(await state()).slice(1)],[true,false,0]);
      await page.unroute("**/recovery",broken);
    }

    // Or there is something by then that nobody has decided about.
    await press();
    await leave("c:7:8");
    await sure.click();
    await waits();
    await unlocked(page);
    assert.deepEqual((await state()).slice(1),[false,1]);
    await settle();
    await press();
    await sure.click();
    await page.locator('output[data-state="revoked"]').waitFor();
    assert.equal(store.row.policy.stopped,true);
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("a correction that the room has does not keep anybody from ending the sharing if the server's copy cannot be changed, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("jadawel",fixture("sales-en-light.xlsx")), {store}=server.rooms.get(id);
    await first.close();
    const page=await person("alice",lang,"jadawel","#live/"+id), target=server.stored(id).list().find((n:any)=>n.kind==="sheet").id, was=server.stored(id).get(target).attrs["c:6:8"], {rev}=store.row;
    await saved(page);
    const path=await writeAway(server,page,"alice","6,8","put right");
    // It says of itself that it puts right what somebody has dismissed. So does the one that follows it.
    await page.evaluate(async({id,target,path})=>{
      const {provision}=await import(path), store=await provision(id,await (await fetch("/v1/live/"+id+"/room")).json()), [{key}]=await store.list();
      await store.update(key,(value:any)=>({...value,gone:[JSON.stringify([target,"c:6:8"])],mends:[[77,0,1]]}));
      store.close();
    },{id,target,path});
    await page.route("**/recovery/*",route=>["PUT","DELETE"].includes(route.request().method())?route.fulfill({status:503,json:{}}):route.fallback());
    await page.goto(server.origin+"/"+lang+"/jadawel?again#live/"+id);
    await t.waitFor(()=>assert.deepEqual([store.row.rev,server.stored(id).get(target).attrs["c:6:8"]],[rev+2,was]),{timeout:20000});
    await saved(page);
    assert.equal((await kept(page)).length,2);
    await allowDownloads(page);
    await tab(page,ar?"الغرفة":"Room").click();
    await button(page,ar?"حفظ وإيقاف المشاركة":"Save and stop sharing").click();
    await button(page,ar?"لديّ الملف. أوقف المشاركة":"I have the file. Stop sharing").click();
    await page.locator('output[data-state="revoked"]').waitFor();
    assert.equal(store.row.policy.stopped,true);
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("nothing is undone while the end of sharing has no answer, in "+lang,{timeout:180000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const sure=(page:Page)=>button(page,ar?"لديّ الملف. أوقف المشاركة":"I have the file. Stop sharing");
    /** Stops sharing up to the request. That is answered when the test says so: by the room, or with this refusal. */
    const stop=async(page:Page,status=0)=>{
      await tab(page,ar?"الغرفة":"Room").click();
      await button(page,ar?"حفظ وإيقاف المشاركة":"Save and stop sharing").click();
      await sure(page).waitFor();
      await page.evaluate(status=>{
        const real=globalThis.fetch, state=globalThis as any;
        state.answer=null;
        globalThis.fetch=async(...request)=>{
          if(!String(request[0]).endsWith("/stop")) return real(...request);
          globalThis.fetch=real;
          await new Promise<void>(go=>{ state.answer=go; });
          return status?Response.json({error:"busy"},{status}):real(...request);
        };
      },status);
      await sure(page).click();
      await answerHeld(page);
    };
    const shut=(page:Page)=>page.evaluate(()=>[...document.querySelectorAll("dialog .live-content,dialog aside,.juice-toast")].every(el=>(el as HTMLElement).inert));
    const failed=async(page:Page)=>{
      await giveAnswer(page);
      await page.waitForFunction(()=>!(document.querySelector("dialog .live-content") as HTMLElement).inert);
      await page.locator(".live-message").filter({hasText:/\S/}).waitFor();
      await saved(page);
    };
    /** The keys for it, and what a browser says first when it is chosen from a menu. */
    const undoing=async(page:Page)=>{
      for(const key of ["Control+z","Meta+z","Control+Shift+z","Meta+Shift+z","Control+y"]) await page.keyboard.press(key);
      assert.deepEqual(await page.evaluate(()=>["historyUndo","historyRedo","insertText"].flatMap(inputType=>[document.querySelector("dialog .live-text textarea"),document.activeElement,document.body].map(at=>
        !at || !at.dispatchEvent(new InputEvent("beforeinput",{inputType,bubbles:true,cancelable:true}))))),Array(9).fill(true));
    };

    // Words: what the browser itself would take back.
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx")), {store}=server.rooms.get(id);
    await first.close();
    const page=await person("alice",lang,"nosos","#live/"+id);
    await saved(page);
    await allowDownloads(page);
    const field=fields(page).first(), before=await field.inputValue();
    await field.focus();
    await page.keyboard.press("End");
    await page.keyboard.type("new");
    const written=await field.inputValue();
    assert.notEqual(written,before);
    await same(server,id,[page]);
    const now=()=>JSON.stringify([store.row.rev,store.entries.length,!!store.row.policy.stopped]), was=now();
    await stop(page,503);
    assert.equal(await shut(page),true);
    await undoing(page);
    assert.equal(await field.inputValue(),written);
    await failed(page);
    assert.equal(now(),was);
    assert.equal((await same(server,id,[page]))[0],written);
    // It did not stop. Nothing is lost, and undo is there again.
    await field.focus();
    await page.evaluate(()=>document.execCommand("undo"));
    await page.waitForFunction(written=>(document.querySelector("dialog .live-text textarea") as HTMLTextAreaElement).value!==written,written);
    const undone=await field.inputValue();
    assert.equal((await same(server,id,[page]))[0],undone);

    // A change of the field that no browser asked about does not reach the document either.
    const then=now();
    await stop(page);
    await undoing(page);
    await page.evaluate(()=>{ document.execCommand("undo"); document.execCommand("redo"); });
    await field.evaluate((area:HTMLTextAreaElement)=>{ area.value="changed"; area.dispatchEvent(new InputEvent("input",{inputType:"historyUndo",bubbles:true})); });
    assert.equal(await field.inputValue(),undone);
    assert.equal((await kept(page)).length,0);
    assert.equal(now(),then);
    await giveAnswer(page);
    await page.locator('output[data-state="revoked"]').waitFor();
    assert.equal(server.stored(id).list().find(({kind}:any)=>kind==="paragraph").text,undone);

    // A formula that was put back: the button beside the words.
    const {page:second,id:sheet}=await share("jadawel",fixture("sales-en-light.xlsx")), {store:cells}=server.rooms.get(sheet);
    await second.close();
    server.grant(sheet,"bob","editor");
    const [alice,bob]=[await person("alice",lang,"jadawel","#live/"+sheet),await person("bob",lang,"jadawel","#live/"+sheet)];
    await saved(alice); await saved(bob);
    await allowDownloads(alice);
    // The way back is there for twelve seconds. Here it stays as long as the test needs it.
    await alice.evaluate(()=>{ const real=globalThis.setTimeout; globalThis.setTimeout=((fn:any,ms=0,...rest:any[])=>ms===12000?0:real(fn,ms,...rest)) as any; });
    const cell=(p:Page)=>p.locator('[data-cell="2,8"]');
    const put=async(p:Page,text:string)=>{ await cell(p).click(); await p.keyboard.type(text); await p.keyboard.press("Enter"); };
    server.offline("bob");
    await bob.locator('output[data-state="offline"]').waitFor();
    await put(bob,"=1+1");
    await alice.waitForTimeout(5);
    await put(alice,"=2+2");
    await saved(alice);
    server.online("bob");
    await bob.evaluate(()=>window.dispatchEvent(new Event("online")));
    await saved(bob);
    await cell(alice).and(alice.locator(".sheet-cell-conflict")).waitFor();
    const won=await cell(alice).textContent(), lost=won==="=1+1"?"=2+2":"=1+1";
    await cell(alice).click();
    await alice.getByRole("button",{name:ar?"استعادة الصيغة الأخرى":"Restore other formula",exact:true}).click();
    const undo=alice.locator(".juice-toast").getByRole("button",{name:ar?"تراجع":"Undo",exact:true});
    await undo.waitFor();
    await cell(alice).getByText(lost,{exact:true}).waitFor();
    await saved(alice);
    const rev=cells.row.rev;
    await stop(alice,503);
    assert.equal(await shut(alice),true);
    await alice.evaluate(()=>(document.querySelector(".juice-toast .juice-undo") as HTMLElement).click());
    assert.equal(await cell(alice).textContent(),lost);
    assert.equal((await kept(alice)).length,0);
    await failed(alice);
    assert.deepEqual([cells.row.rev,!!cells.row.policy.stopped],[rev,false]);
    await undo.click();
    for(const p of [alice,bob]) await cell(p).getByText(won!,{exact:true}).waitFor();
    await undo.waitFor({state:"detached"});
    await saved(alice);
    await well(page,alice,bob);
  });

  for(const lang of ["en","ar"]) await t.test("the window for access says nothing about a document that is closed, in "+lang,{timeout:120000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {page:first,id}=await share("nosos",fixture("Loom Yard.docx")), {store,sockets}=server.rooms.get(id);
    await first.close();
    server.grant(id,"erin","editor");
    const page=await person("alice",lang,"nosos","#live/"+id);
    await saved(page);
    const beCalled=(value:string)=>page.context().addCookies([{name:"who",value,url:server.origin}]);
    const access=page.getByRole("dialog",{name:ar?"مشاركة هذا المستند":"Share this document",exact:true}), again=button(page,ar?"فتح المستند من جديد":"Open the document again");
    const invite=async(name:string)=>{
      if(!await access.isVisible()) await button(page,ar?"إدارة الوصول":"Manage access").click();
      await access.getByRole("listitem").first().waitFor();
      await access.getByLabel(ar?"معرّف الحساب":"Account ID").fill(name);
      await access.getByRole("button",{name:ar?"دعوة":"Invite",exact:true}).click();
    };
    // Everything that was ever said there, also if it is gone by the time that somebody looks.
    await page.evaluate(()=>{
      const toasts:string[]=(globalThis as any).toasts=[];
      new MutationObserver(all=>{ for(const {addedNodes} of all) for(const node of addedNodes)
        if(node instanceof Element && node.classList.contains("juice-toast")) toasts.push(node.textContent!); }).observe(document.body,{childList:true,subtree:true});
    });
    const toasts=()=>page.evaluate(()=>(globalThis as any).toasts.splice(0) as string[]);
    /** The next invitation is answered when the test says so, by the server or with this refusal. */
    const hold=(status=0)=>page.evaluate(status=>{
      const real=globalThis.fetch, state=globalThis as any;
      state.answer=null;
      globalThis.fetch=async(...request)=>{
        if(!String(request[0]).endsWith("/invite")) return real(...request);
        globalThis.fetch=real;
        const answer=status?Response.json({error:"denied"},{status}):await real(...request);
        await new Promise<void>(go=>{ state.answer=go; });
        return answer;
      };
    },status);
    const held=()=>page.waitForFunction(()=>(globalThis as any).answer);
    const answered=()=>page.evaluate(()=>{ (globalThis as any).answer(); return new Promise<void>(done=>setTimeout(done,200)); });
    const closed=async(how:()=>any)=>{
      await beCalled("erin");
      await how();
      await page.locator(".live-message").filter({hasText:ar?"سُجّل الدخول الآن بحساب آخر.":"Another account is signed in now."}).waitFor();
      await access.waitFor({state:"detached"});
    };
    const cut=()=>{ for(const end of [...sockets] as any[]) if(end.who==="alice") end.ws.close(4003); };
    const back=async()=>{ await beCalled("alice"); await again.click(); await saved(page); };
    const given=()=>JSON.stringify(store.row.policy);

    // What is refused while the document is open is said, with the window and without it.
    for(const shut of [false,true]) {
      const before=given();
      await hold(403);
      await invite("bob");
      await held();
      if(shut) { await page.keyboard.press("Escape"); await access.waitFor({state:"detached"}); }
      await answered();
      assert.deepEqual(await toasts(),[ar?"لا تملك صلاحية الوصول إلى هذا المستند.":"You have no access to this document."]);
      assert.equal(given(),before);
    }

    // Somebody else is signed in when it arrives. The line of the panel says so, and nothing else does.
    const before=given();
    await invite("");
    await closed(()=>invite("bob"));
    await page.evaluate(()=>new Promise<void>(done=>setTimeout(done,200)));
    assert.deepEqual(await toasts(),[]);
    assert.equal(given(),before);
    await back();

    // Done for the owner, and answered after the document was closed or while it is open anew.
    for(const reopen of [false,true]) {
      await hold();
      await invite(reopen?"dora":"carol");
      await held();
      await closed(cut);
      if(reopen) await back();
      await answered();
      assert.deepEqual(await toasts(),[]);
      if(!reopen) await back();
    }
    assert.deepEqual(Object.keys(store.row.policy.grants).sort(),["carol","dora","erin"]);

    // A refusal that comes when another document is open is not about that one.
    await hold(403);
    await invite("bob");
    await held();
    await page.keyboard.press("Escape");
    await access.waitFor({state:"detached"});
    await button(page,ar?"تسجيل الخروج":"Sign out").click();
    const empty=button(page,ar?"بدء مستند فارغ":"Start an empty one");
    await empty.waitFor();
    await returns(t,page,server,"alice");
    await empty.click();
    await saved(page);
    assert.ok(!page.url().endsWith(id));
    await answered();
    assert.deepEqual(await toasts(),[]);
    assert.equal(store.row.policy.grants.bob,undefined);
    await well(page);
  });

  await t.test("an admin's browser checks the audit log itself",{timeout:60000},async t=>{
    const {server,person,well}=await setup(t,browser);
    const tenant="11111111-1111-4111-8111-111111111111", nil="00000000-0000-0000-0000-000000000000", records:any[]=[];
    for(let i=0;i<7;i++) records.push(await follow({region:"edge",tenant},records.at(-1),{time_ms:1800000000000+i*1000,actor:i%2?nil:"22222222-2222-4222-8222-222222222222",
      event:i%2?"login_denied":"login",target:nil,outcome:i%2?"denied":"success",policy:1,op:crypto.randomUUID()}));
    const log=(after:number,all=records)=>({region:"edge",tenant,head:{seq:7,hash:records[6].hash},records:all.slice(after,after+3)});
    const about={handle:"acme",admin:true,mfa:true,issuer:"https://login.acme.test/tenant",clientId:"acme-client"};
    server.companies.set("alice",{about,log});
    const spoiled=structuredClone(records);
    spoiled[4].outcome="denied";
    server.companies.set("bob",{about,log:after=>log(after,spoiled)});
    server.companies.set("carol",{about:{handle:"acme",admin:false},log});
    server.companies.set("dave",{about:{...about,mfa:false},log});
    const open=async(who:string,lang="en")=>{
      const page=await person(who,lang);
      await page.locator("#liveShare").click();
      await button(page,lang==="ar"?"بدء مستند فارغ":"Start an empty one").click();
      await saved(page);
      return page;
    };
    const alice=await open("alice"), company=alice.getByRole("dialog",{name:"acme",exact:true});
    await button(alice,"Organization").click();
    await company.getByText("Verified",{exact:true}).waitFor();
    assert.equal(await company.getByRole("row").count(),8);
    for(const [name,test] of [["CSV",(text:string)=>text.split("\r\n").length===9],["JSON",(text:string)=>JSON.parse(text).records.length===7]] as const) {
      const saving=alice.waitForEvent("download");
      await company.getByRole("button",{name,exact:true}).click();
      const file=await saving, parts:Buffer[]=[];
      for await(const part of await file.createReadStream()) parts.push(part as Buffer);
      assert.equal(file.suggestedFilename(),"audit-acme."+name.toLowerCase());
      assert.ok(test(Buffer.concat(parts).toString()),name);
    }
    const bob=await open("bob","ar");
    await button(bob,"المؤسسة").click();
    await bob.getByText("رُصد تلاعب عند التسلسل 5",{exact:true}).waitFor();
    assert.equal(await bob.locator(".audit-broken").count(),3);
    const carol=await open("carol"), dave=await open("dave");
    assert.equal(await button(carol,"Organization").count(),0);
    await button(dave,"Organization").click();
    await dave.getByText("Sign in with a second factor to read the audit log.").waitFor();
    assert.equal(await dave.getByRole("table").count(),0);
    await well(alice,bob,carol,dave);
  });

  await t.test("an organization is added by the operator and looked after by its admin",{timeout:60000},async t=>{
    const {server,person,well}=await setup(t,browser), log=()=>({region:"edge",tenant:"t",head:null,records:[]});
    const asked:any[]=[], held:any={handle:"acme",issuer:"https://login.acme.test",clientId:"old",domains:["acme.test"],admins:["o.a","o.b"],enabled:true,secret:true};
    server.companies.set("olga",{about:{handle:null,operator:true,mfa:true},ask(handle,settings) {
      if(!settings) return handle==="acme"?[200,{operator:true,mfa:true,...held}]:[404,{error:"missing"}];
      asked.push(settings);
      if(settings.issuer.includes("nobody")) return [422,{error:"issuer",field:"issuer"}];
      return [201,{operator:true,mfa:true,secret:false,admins:[],...settings}];
    }});
    server.companies.set("alice",{about:{admin:true,mfa:true,...held},log,ask(_,settings) {
      asked.push(settings);
      if(settings.domains.includes("wrong")) return [400,{error:"invalid",field:"domains"}];
      return [200,{admin:true,mfa:true,...Object.assign(held,settings)}];
    }});
    const olga=await person("olga"), all=olga.getByRole("dialog",{name:"Organizations",exact:true});
    await olga.locator("#liveShare").click();
    await button(olga,"Organizations").click();
    const name=all.getByRole("textbox",{name:"Organization",exact:true});
    await name.first().fill("New-Co");
    await all.getByRole("button",{name:"Open",exact:true}).click();
    await olga.waitForFunction(()=>(document.querySelector("#oidc-handle") as HTMLInputElement)?.value==="new-co");
    // One-line boxes are as tall as every other box of the panel.
    const tall=await all.locator(".oidc-grid input.text-input").evaluateAll(boxes=>boxes.map(b=>b.getBoundingClientRect().height));
    assert.ok(tall.length>=3 && tall.every(h=>h>=32),`heights ${tall}`);
    await all.getByRole("button",{name:"Save",exact:true}).click();
    // What is missing is where the cursor is.
    assert.ok(await all.getByLabel("Issuer URL").evaluate(el=>el===document.activeElement && el.getAttribute("aria-invalid")==="true"));
    assert.equal(asked.length,0);
    await all.getByLabel("Issuer URL").fill("https://nobody.test");
    await all.getByLabel("Client ID").fill("maktab");
    await all.getByLabel("E-mail domains").fill("new.co, New.example");
    await all.getByRole("button",{name:"Save",exact:true}).click();
    await olga.getByText("The issuer did not answer as an identity provider.",{exact:true}).waitFor();
    await all.getByLabel("Issuer URL").fill("https://login.new.co");
    await all.getByRole("button",{name:"Save",exact:true}).click();
    await olga.getByText("Sign-in settings saved",{exact:true}).waitFor();
    assert.deepEqual(asked.at(-1),{handle:"new-co",issuer:"https://login.new.co",clientId:"maktab",domains:["new.co","New.example"],enabled:true});
    await all.getByText("The client secret is not set up on the server yet.",{exact:true}).waitFor();
    await name.first().fill("acme");
    await all.getByRole("button",{name:"Open",exact:true}).click();
    await olga.waitForFunction(()=>(document.querySelector("#oidc-clientId") as HTMLInputElement)?.value==="old");

    const alice=await person("alice","ar");
    await alice.locator("#liveShare").click();
    assert.equal(await button(alice,"المؤسسات").count(),0);
    await button(alice,"بدء مستند فارغ").click();
    await saved(alice);
    await button(alice,"المؤسسة").click();
    const own=alice.getByRole("dialog",{name:"acme",exact:true});
    // With another issuer all accounts would be others. That is not for an admin.
    assert.notEqual(await own.getByLabel("عنوان جهة الإصدار").getAttribute("readonly"),null);
    assert.equal(await own.getByRole("checkbox").count(),0);
    await own.getByLabel("نطاقات البريد الإلكتروني").fill("wrong");
    await own.getByRole("button",{name:"حفظ",exact:true}).click();
    await alice.waitForFunction(()=>document.activeElement?.id==="oidc-domains" && document.activeElement.getAttribute("aria-invalid")==="true");
    await own.getByLabel("نطاقات البريد الإلكتروني").fill("acme.test\nacme.example");
    await own.getByRole("button",{name:"حفظ",exact:true}).click();
    await alice.getByText("حُفظت إعدادات تسجيل الدخول",{exact:true}).waitFor();
    assert.deepEqual(asked.at(-1),{handle:"acme",issuer:"https://login.acme.test",clientId:"old",domains:["acme.test","acme.example"],admins:["o.a","o.b"]});
    await well(olga,alice);
  });

  for(const [lang,theme] of [["en","light"],["ar","dark"],["en","dark"],["ar","light"]]) await t.test("the tools fit a small window and can be read, in "+lang+" and "+theme,{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser), ar=lang==="ar";
    const {id}=await share("nosos",fixture("Loom Yard.docx"));
    server.companies.set("alice",{about:{handle:"acme",admin:true,mfa:true,issuer:"https://login.acme.test/tenant",clientId:"acme-client",domains:["acme.test"],admins:["o.1"],secret:false},
      log:()=>({region:"edge",tenant:"t",head:null,records:[]})});
    const page=await person("alice",lang,"nosos","#live/"+id);
    await page.evaluate(theme=>{ document.documentElement.dataset.theme=theme; },theme);
    await saved(page);
    await page.setViewportSize({width:640,height:400});
    const visible=await page.evaluate(()=>{ const box=document.querySelector(".live-panel > header")!; return box.scrollWidth<=box.clientWidth; });
    assert.ok(visible);
    for(const [name,part] of [[ar?"سجل الإصدارات":"Version history",".version-row"],[ar?"إدارة الوصول":"Manage access",".access-row"],[ar?"المؤسسة":"Organization",".oidc-grid"]]) {
      await button(page,name).click();
      const open=page.locator("dialog.juice");
      await open.locator(part).first().waitFor();
      await page.waitForTimeout(700);
      const seen=await open.evaluate(box=>{
        const light=(css:string)=>{ const c=document.createElement("canvas").getContext("2d",{willReadFrequently:true})!; c.fillStyle=css; c.fillRect(0,0,1,1);
          return [...c.getImageData(0,0,1,1).data].slice(0,3).map(v=>{ v/=255; return v<=.03928?v/12.92:((v+.055)/1.055)**2.4; }).reduce((n,v,i)=>n+v*[.2126,.7152,.0722][i],0); };
        const ratio=(node:Element)=>{ let back=node; while(getComputedStyle(back).backgroundColor==="rgba(0, 0, 0, 0)") back=back.parentElement!;
          const [a,b]=[light(getComputedStyle(node).color),light(getComputedStyle(back).backgroundColor)].sort((x,y)=>y-x); return (a+.05)/(b+.05); };
        const rect=box.getBoundingClientRect();
        return {wide:box.scrollWidth<=box.clientWidth,inside:rect.left>=0 && rect.right<=innerWidth+.5 && rect.top>=0 && rect.bottom<=innerHeight+.5,
          font:getComputedStyle(box).fontFamily,end:Math.abs(document.documentElement.dir==="rtl"?rect.left:innerWidth-rect.right)<1,
          // Everything that says something, the small print too.
          low:[...box.querySelectorAll("*")].filter(node=>node.getClientRects().length && !node.matches(":disabled, option, svg *") &&
            (node.matches("input:not([type=checkbox]), textarea, select") || [...node.childNodes].some(child=>child.nodeType===3 && child.textContent!.trim())))
            .map(node=>[node.className,node.textContent,ratio(node)]).filter(([,,n])=>(n as number)<4.5)};
      });
      assert.deepEqual([seen.wide,seen.inside,seen.low],[true,true,[]],name);
      assert.match(seen.font,/^"?Inter/);
      if(name===(ar?"سجل الإصدارات":"Version history")) assert.ok(seen.end);
      await page.keyboard.press("Escape");
      await open.waitFor({state:"detached"});
    }
    assert.equal(server.rooms.size,1);
    await well(page);
  });

  await t.test("a link with a passcode, and the end of sharing",{timeout:60000},async t=>{
    const {server,person,share,well}=await setup(t,browser);
    const {page:alice,id}=await share("nosos",fixture("Loom Yard.docx"));
    const stranger=await person("eve","en","nosos","#live/"+id);
    await stranger.getByRole("alert").getByText("Your account ID").waitFor();
    assert.equal(await stranger.locator("[role=alert] code").textContent(),"eve");
    await tab(alice,"Invite").click();
    const invite=alice.getByRole("tabpanel");
    await invite.getByLabel("Account ID").fill("eve");
    await invite.getByLabel("Access",{exact:true}).selectOption("commenter");
    await button(alice,"Invite").click();
    await invite.getByText("Invite created",{exact:true}).waitFor();
    assert.equal(server.rooms.get(id).store.row.policy.grants.eve.role,"commenter");
    await alice.evaluate(()=>Object.defineProperty(navigator,"clipboard",{value:{writeText:async(text:string)=>{(window as any).copied=text;}}}));
    await button(alice,"Copy link").click();
    assert.equal(await alice.evaluate(()=>(window as any).copied),server.origin+"/#live/"+id);
    await alice.getByPlaceholder("Passcode (optional)").fill("sesame");
    await button(alice,"Create view link").click();
    await invite.getByText('View link created',{exact:true}).waitFor();
    const link=new URL(await alice.locator('dialog input[type="url"]').inputValue());
    await button(alice,"Copy link").click();
    await alice.waitForFunction(url=>(window as any).copied===url,link.href);
    const guest=await person("","en","nosos","#s/"+link.pathname.slice(3));
    await guest.getByPlaceholder("Passcode, if").fill("wrong");
    assert.doesNotMatch(guest.url(),/#s/);
    await button(guest,"Open the shared document").click();
    await guest.getByRole("alert").getByText("no access").waitFor();
    await guest.getByPlaceholder("Passcode, if").fill("sesame");
    await button(guest,"Open the shared document").click();
    await same(server,id,[alice,guest]);
    // Somebody who only looks never gets the document library, let alone the history.
    assert.equal(await guest.evaluate(()=>performance.getEntriesByType("resource").some(({name})=>/live-loro/.test(name))),false);
    assert.equal(await alice.evaluate(()=>performance.getEntriesByType("resource").some(({name})=>/live-loro/.test(name))),true);
    // Without a file picker the owner says that the file is there.
    await alice.evaluate(()=>{ delete (window as any).showSaveFilePicker; (Window.prototype as any).showSaveFilePicker=undefined; });
    assert.equal(await tab(guest,"Invite").count(),0);
    assert.equal(await button(guest,"Save and stop sharing").count(),0);
    await tab(alice,"Room").click();
    const saving=alice.waitForEvent("download");
    await button(alice,"Save and stop sharing").click();
    const copy=await (await saving).createReadStream(), parts=[];
    for await(const part of copy) parts.push(part);
    assert.equal(JSON.parse(Buffer.concat(parts).toString()).nodes.length,server.stored(id).list().length);
    await button(alice,"I have the file. Stop sharing").click();
    for(const page of [alice,guest]) await page.locator('output[data-state="revoked"]').waitFor();
    await well(alice,guest);
  });

  await t.test("keyboard events stay out of the host when modal focus falls outside the panel",{timeout:90000},async t=>{
    const {server,person,well}=await setup(t,browser);
    type HostEvent={type:string,key?:string,ctrl?:boolean,meta?:boolean,shift?:boolean};
    const attachHost=(target:Page)=>target.evaluate(()=>{
      const hostEvents:HostEvent[]=(globalThis as any).hostEvents=[];
      for(const type of ["keydown","keyup","keypress","beforeinput","input","copy","cut","paste"]) {
        window.addEventListener(type,event=>{
          if(type==="keydown") {
            const keyEvent=event as KeyboardEvent;
            if((keyEvent.ctrlKey || keyEvent.metaKey) && keyEvent.key.toLowerCase()==="s") keyEvent.preventDefault();
            hostEvents.push({type,key:keyEvent.key,ctrl:keyEvent.ctrlKey,meta:keyEvent.metaKey,shift:keyEvent.shiftKey});
          } else hostEvents.push({type});
        });
      }
      const hostField=document.createElement("textarea");
      hostField.id="host-field";
      hostField.value="host";
      document.getElementById("main-workspace")!.append(hostField);
    });
    const hostEvents=(target:Page)=>target.evaluate(()=>(globalThis as any).hostEvents as HostEvent[]);
    const leaked=(target:Page)=>target.evaluate(()=>(globalThis as any).leaked as string[]);
    const active=(target:Page)=>target.evaluate(()=>({
      tag:document.activeElement?.tagName,
      inPanel:!!document.querySelector(".live-panel")?.contains(document.activeElement),
      open:!!(document.querySelector(".live-panel") as HTMLDialogElement|null)?.open,
    }));
    /** Exercise external clipboard, input and undo beforeinput events while focus is outside `panel`. */
    const probeExternalInput=(target:Page)=>target.evaluate(()=>{
      for(const type of ["copy","cut","paste","input"]) document.body.dispatchEvent(new Event(type,{bubbles:true,cancelable:true}));
      return !document.getElementById("host-field")!.dispatchEvent(
        new InputEvent("beforeinput",{inputType:"historyUndo",bubbles:true,cancelable:true}));
    });

    const page=await person("alice","en","nosos");
    // Register host listeners before the panel mounts, matching the real shell.
    await attachHost(page);

    await page.locator("#liveShare").click();
    await page.locator('dialog input[type="file"]').setInputFiles(fixture("Loom Yard.docx"));
    await saved(page);
    const id=/#live\/(.*)/.exec(page.url())![1];

    // Normal typing and IME inside the panel keep working with zero host leaks.
    const first=fields(page).first(), original=await first.inputValue();
    await first.evaluate((area:HTMLTextAreaElement)=>{ area.focus(); area.setSelectionRange(area.value.length,area.value.length); });
    await page.keyboard.type(" ok");
    await saved(page);
    await first.evaluate((area:HTMLTextAreaElement)=>{
      area.focus();
      area.setSelectionRange(area.value.length,area.value.length);
      area.dispatchEvent(new CompositionEvent("compositionstart",{bubbles:true}));
      area.setRangeText("に",area.value.length,area.value.length,"end");
      area.dispatchEvent(new InputEvent("input",{bubbles:true,isComposing:true}));
      area.setRangeText("日本",area.value.length-1,area.value.length,"end");
      area.dispatchEvent(new CompositionEvent("compositionend",{bubbles:true,data:"日本"}));
    });
    const edited=original+" ok日本";
    assert.equal((await same(server,id,[page]))[0],edited);
    assert.deepEqual(await hostEvents(page),[]);

    // 1) Focus falls to body after blur (as when a control becomes inert): native focus stays on
    //    body, and real typing + shortcuts + clipboard/input events never reach the host.
    await page.evaluate(()=>(document.activeElement as HTMLElement|null)?.blur());
    assert.deepEqual(await active(page),{tag:"BODY",inPanel:false,open:true});
    await page.keyboard.type("lost");
    await page.keyboard.type("lost");
    for(const shortcut of ["Control+s","Control+k","Control+z","Meta+z","Control+y","Control+Shift+z","Meta+Shift+z","Meta+y","Control+Shift+y"]) {
      await page.keyboard.press(shortcut);
    }
    assert.equal(await probeExternalInput(page),true);

    // Explicit cancellation vs browser-reserved/composition non-cancellation contract (`commands.rs::step_key`).
    const keyResults=await page.evaluate(()=>{
      const check=(init:KeyboardEventInit)=>!document.body.dispatchEvent(new KeyboardEvent("keydown",{bubbles:true,cancelable:true,...init}));
      return {
        cancelled:[
          check({key:"z",code:"KeyZ",ctrlKey:true}),
          check({key:"Z",code:"KeyZ",ctrlKey:true,shiftKey:true}),
          check({key:"z",code:"KeyZ",metaKey:true}),
          check({key:"Z",code:"KeyZ",metaKey:true,shiftKey:true}),
          check({key:"y",code:"KeyY",ctrlKey:true}),
          check({key:"ئ",code:"KeyZ",ctrlKey:true}),
          check({key:"غ",code:"KeyY",ctrlKey:true}),
        ],
        preserved:[
          check({key:"y",code:"KeyY",metaKey:true}),
          check({key:"Y",code:"KeyY",ctrlKey:true,shiftKey:true}),
          check({key:"Y",code:"KeyY",metaKey:true,shiftKey:true}),
          check({key:"z",code:"KeyZ",ctrlKey:true,metaKey:true}),
          check({key:"z",code:"KeyZ",ctrlKey:true,altKey:true}),
          check({key:"z",code:"KeyZ",ctrlKey:true,isComposing:true}),
          check({key:"y",code:"KeyY",ctrlKey:true,isComposing:true}),
          check({key:"w",code:"KeyZ",ctrlKey:true}),
          check({key:"s",code:"KeyS",ctrlKey:true}),
          check({key:"Tab",code:"Tab",ctrlKey:true}),
          check({key:"Tab",code:"Tab",isComposing:true}),
        ],
      };
    });
    assert.deepEqual(keyResults.cancelled,Array(7).fill(true));
    assert.deepEqual(keyResults.preserved,Array(11).fill(false));
    assert.deepEqual(await active(page),{tag:"BODY",inPanel:false,open:true});
    assert.equal(await first.inputValue(),edited);
    assert.deepEqual(await hostEvents(page),[]);

    // 2) Focus falls to body when a focused control inside the panel is removed (revoking a link).
    await tab(page,"Invite").click();
    await button(page,"Create view link").click();
    const revokeLink=button(page,"Revoke link");
    await revokeLink.waitFor();
    await revokeLink.focus();
    assert.equal(await revokeLink.evaluate(el=>el===document.activeElement),true);
    await page.keyboard.press("Enter");
    await revokeLink.waitFor({state:"detached"});
    await page.waitForFunction(()=>document.activeElement===document.body);
    await page.keyboard.type("lost");
    for(const shortcut of ["Control+s","Control+z","Control+y","Control+Shift+z","Meta+z","Meta+Shift+z"]) {
      await page.keyboard.press(shortcut);
    }
    assert.deepEqual(await active(page),{tag:"BODY",inPanel:false,open:true});
    assert.deepEqual(await hostEvents(page),[]);

    // Plain Tab and Shift+Tab recover focus to the specific first and last rendered controls of the
    // modal from body (even when the removed control was at the end of the panel's tab order).
    const firstPanelControl=button(page,"Version history"), lastPanelControl=button(page,"Create view link");
    await page.keyboard.press("Tab");
    const afterTab=await active(page);
    assert.deepEqual([afterTab.inPanel,afterTab.open],[true,true]);
    assert.equal(await firstPanelControl.evaluate(el=>el===document.activeElement),true);
    await firstPanelControl.blur();
    assert.deepEqual(await active(page),{tag:"BODY",inPanel:false,open:true});
    await page.keyboard.press("Shift+Tab");
    const afterShiftTab=await active(page);
    assert.deepEqual([afterShiftTab.inPanel,afterShiftTab.open],[true,true]);
    assert.equal(await lastPanelControl.evaluate(el=>el===document.activeElement),true);
    assert.deepEqual(await hostEvents(page),[]);

    // Nested dialogs inside the panel keep working (typing, body-focus containment, Tab/Shift+Tab, Escape).
    await button(page,"Manage access").click();
    const access=page.getByRole("dialog",{name:"Share this document",exact:true});
    await access.waitFor();
    await access.getByRole("listitem").first().waitFor();
    const nestedClose=access.getByRole("button",{name:"Close",exact:true});
    const nestedHistory=access.getByRole("checkbox",{name:"Viewers can see earlier versions",exact:true});
    const account=access.getByLabel("Account ID");
    await account.focus();
    await page.keyboard.type("bob");
    assert.equal(await account.inputValue(),"bob");
    await account.blur();
    assert.deepEqual(await active(page),{tag:"BODY",inPanel:false,open:true});
    await page.keyboard.type("nested");
    await page.keyboard.press("Control+z");
    await page.keyboard.press("Tab");
    assert.equal(await nestedClose.evaluate(el=>el===document.activeElement),true);
    await nestedClose.blur();
    assert.deepEqual(await active(page),{tag:"BODY",inPanel:false,open:true});
    await page.keyboard.press("Shift+Tab");
    assert.equal(await nestedHistory.evaluate(el=>el===document.activeElement),true);
    await page.keyboard.press("Escape");
    await access.waitFor({state:"detached"});
    assert.equal((await active(page)).open,true);
    assert.deepEqual(await hostEvents(page),[]);

    // Same-task close + immediate reopen before the queued `close` event fires keeps the guard armed.
    await page.evaluate(()=>new Promise<void>(resolve=>{
      const panel=document.querySelector(".live-panel") as HTMLDialogElement;
      panel.addEventListener("close",()=>resolve(),{once:true});
      panel.close();
      (document.getElementById("liveShare") as HTMLButtonElement).click();
    }));
    assert.equal((await active(page)).open,true);
    await page.evaluate(()=>(document.activeElement as HTMLElement|null)?.blur());
    assert.deepEqual(await active(page),{tag:"BODY",inPanel:false,open:true});
    await page.keyboard.type("same-task");
    await page.keyboard.press("Control+s");
    await page.keyboard.press("Control+z");
    assert.equal(await probeExternalInput(page),true);
    assert.deepEqual(await hostEvents(page),[]);
    // Verify the shell's own uncleared leak log stayed empty throughout the open modal (including same-task reopen).
    await well(page);

    // Stacking order A: unrelated modal opened ABOVE the panel is not interfered with; containment resumes on close.
    await page.evaluate(()=>{
      const box=document.createElement("dialog");
      box.id="other-modal";
      const field=document.createElement("input");
      field.setAttribute("aria-label","Other modal input");
      box.append(field);
      (globalThis as any).otherKeys=[];
      box.addEventListener("keydown",e=>(globalThis as any).otherKeys.push(e.key));
      document.body.append(box);
      box.showModal();
      field.focus();
    });
    await page.keyboard.type("hi");
    assert.equal(await page.locator("#other-modal input").inputValue(),"hi");
    await page.keyboard.press("Control+z");
    assert.equal(await page.evaluate(()=>((globalThis as any).otherKeys as string[]).some(k=>k==="h")),true);
    assert.equal(await page.evaluate(()=>((globalThis as any).otherKeys as string[]).some(k=>k==="i")),true);
    assert.equal(await page.evaluate(()=>((globalThis as any).otherKeys as string[]).some(k=>k.toLowerCase()==="z")),true);
    await page.keyboard.press("Escape");
    await page.waitForFunction(()=>!(document.getElementById("other-modal") as HTMLDialogElement).open);
    await page.evaluate(()=>document.getElementById("other-modal")!.remove());
    assert.equal((await active(page)).open,true);
    await page.evaluate(()=>(document.activeElement as HTMLElement|null)?.blur());
    const afterOther=(await hostEvents(page)).length, leakedAfterOther=(await leaked(page)).length;
    await page.keyboard.type("contained");
    await page.keyboard.press("Control+z");
    assert.equal(await probeExternalInput(page),true);
    assert.deepEqual((await hostEvents(page)).slice(afterOther),[]);
    assert.deepEqual((await leaked(page)).slice(leakedAfterOther),[]);

    // Closing the panel with Escape restores host shortcuts; ordinary reopening re-arms full containment.
    await page.keyboard.press("Escape");
    await page.waitForFunction(()=>!(document.querySelector(".live-panel") as HTMLDialogElement).open);
    const afterClose=(await hostEvents(page)).length;
    await page.keyboard.press("Control+s");
    await page.keyboard.press("Control+z");
    await page.keyboard.press("k");
    const resumed=(await hostEvents(page)).slice(afterClose);
    assert.ok(resumed.some(k=>k.type==="keydown" && k.ctrl && k.key?.toLowerCase()==="s"),"host Ctrl+S resumes after close");
    assert.ok(resumed.some(k=>k.type==="keydown" && k.ctrl && k.key?.toLowerCase()==="z"),"host Ctrl+Z resumes after close");
    assert.ok(resumed.some(k=>k.type==="keydown" && !k.ctrl && !k.meta && k.key==="k"),"host plain key resumes after close");

    await page.locator("#liveShare").click();
    await page.waitForFunction(()=>(document.querySelector(".live-panel") as HTMLDialogElement).open);
    await page.evaluate(()=>(document.activeElement as HTMLElement|null)?.blur());
    const afterReopen=(await hostEvents(page)).length, leakedAfterReopen=(await leaked(page)).length;
    await page.keyboard.type("reopened");
    await page.keyboard.press("Control+s");
    await page.keyboard.press("Control+z");
    assert.equal(await probeExternalInput(page),true);
    assert.deepEqual((await hostEvents(page)).slice(afterReopen),[]);
    assert.deepEqual((await leaked(page)).slice(leakedAfterReopen),[]);
    await button(page,"Close").click();
    await page.waitForFunction(()=>!(document.querySelector(".live-panel") as HTMLDialogElement).open);
    const afterSecondClose=(await hostEvents(page)).length;
    await page.keyboard.press("Control+s");
    assert.ok((await hostEvents(page)).slice(afterSecondClose).some(k=>k.type==="keydown" && k.ctrl && k.key?.toLowerCase()==="s"),"host shortcuts resume after second close");

    // Stacking order B: unrelated modal opened UNDERNEATH the panel must not disable containment,
    // stays unaffected after panel closes, and takes over if later reopened above the panel.
    const underPage=await person("alice","en","nosos","#live/"+id);
    await saved(underPage);
    await attachHost(underPage);
    await underPage.evaluate(()=>new Promise<void>(resolve=>{
      const panel=document.querySelector(".live-panel") as HTMLDialogElement;
      panel.addEventListener("close",()=>resolve(),{once:true});
      panel.close();
    }));
    await underPage.evaluate(()=>{
      const box=document.createElement("dialog");
      box.id="under-modal";
      const field=document.createElement("input");
      field.setAttribute("aria-label","Under modal input");
      box.append(field);
      (globalThis as any).underKeys=[];
      box.addEventListener("keydown",e=>(globalThis as any).underKeys.push(e.key));
      document.body.append(box);
      box.showModal();
      (document.getElementById("liveShare") as HTMLButtonElement).click();
    });
    await underPage.waitForFunction(()=>(document.querySelector(".live-panel") as HTMLDialogElement).matches(":modal") &&
      (document.getElementById("under-modal") as HTMLDialogElement).matches(":modal"));
    await underPage.evaluate(()=>(document.activeElement as HTMLElement|null)?.blur());
    assert.deepEqual(await active(underPage),{tag:"BODY",inPanel:false,open:true});
    await underPage.keyboard.type("above");
    await underPage.keyboard.press("Control+s");
    await underPage.keyboard.press("Control+z");
    assert.equal(await probeExternalInput(underPage),true);
    assert.deepEqual(await hostEvents(underPage),[]);
    assert.deepEqual(await underPage.evaluate(()=>(globalThis as any).underKeys),[]);
    // Uncleared shell leak log also confirms zero keydown/input/paste leaks after close+reopen over another modal.
    await well(underPage);

    // Closing the shared panel leaves the underlying modal open and working normally.
    await underPage.keyboard.press("Escape");
    await underPage.waitForFunction(()=>!(document.querySelector(".live-panel") as HTMLDialogElement).open);
    assert.equal(await underPage.evaluate(()=>(document.getElementById("under-modal") as HTMLDialogElement).matches(":modal")),true);
    await underPage.locator("#under-modal input").focus();
    await underPage.keyboard.type("ok");
    assert.equal(await underPage.locator("#under-modal input").inputValue(),"ok");
    assert.deepEqual(await underPage.evaluate(()=>(globalThis as any).underKeys),["o","k"]);

    // Reopen panel above `#under-modal`, then re-stack `#under-modal` above `panel` in the same task.
    const syncTop=await underPage.evaluate(()=>{
      (document.getElementById("liveShare") as HTMLButtonElement).click();
      const box=document.getElementById("under-modal") as HTMLDialogElement;
      const field=box.querySelector("input") as HTMLInputElement;
      box.close();
      box.showModal();
      field.focus();
      field.setSelectionRange(field.value.length,field.value.length);
      const before=(globalThis as any).underKeys.length;
      field.dispatchEvent(new KeyboardEvent("keydown",{key:"x",bubbles:true,cancelable:true}));
      return (globalThis as any).underKeys.slice(before) as string[];
    });
    assert.deepEqual(syncTop,["x"]);
    await underPage.keyboard.type("top");
    assert.equal(await underPage.locator("#under-modal input").inputValue(),"oktop");
    await underPage.keyboard.press("Escape");
    await underPage.waitForFunction(()=>!(document.getElementById("under-modal") as HTMLDialogElement).open);
    await underPage.evaluate(()=>document.getElementById("under-modal")!.remove());
    assert.equal((await active(underPage)).open,true);
    await underPage.evaluate(()=>(document.activeElement as HTMLElement|null)?.blur());
    const afterRestack=(await hostEvents(underPage)).length, leakedAfterRestack=(await leaked(underPage)).length;
    await underPage.keyboard.type("guarded");
    await underPage.keyboard.press("Control+s");
    assert.equal(await probeExternalInput(underPage),true);
    assert.deepEqual((await hostEvents(underPage)).slice(afterRestack),[]);
    assert.deepEqual((await leaked(underPage)).slice(leakedAfterRestack),[]);
    await well();
  });
});
