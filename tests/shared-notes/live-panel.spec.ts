// People at one shared document in real browsers: the panel as it is published, against the real
// room. One engine can be chosen with MAKTAB_BROWSER.
import test from "node:test";
import { strict as assert } from "node:assert";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { chromium, firefox, webkit } from "playwright";
import type { Browser, Page } from "playwright";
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
  const server=await host(files.out), errors:string[]=[];
  t.after(()=>server.close());
  const person=async(name:string,lang="en",app="nosos",hash="")=>{
    const context=await browser.newContext({viewport:{width:1280,height:800},acceptDownloads:true});
    t.after(()=>context.close());
    if(name) await context.addCookies([{name:"who",value:name,url:server.origin}]);
    const page=await context.newPage();
    page.setDefaultTimeout(15000);
    page.on("pageerror",error=>errors.push(name+": "+error.message));
    page.on("console",message=>{ if(/Content.Security.Policy|refused/i.test(message.text())) errors.push(name+": "+message.text()); });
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
    for(const page of pages) assert.deepEqual(await page.evaluate(()=>(globalThis as any).leaked),[]);
  };
  return {server,person,share,well};
}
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
      await page.route("**/v1/live",route=>route.fulfill({json:{subject:"alice",originalUploadFormats}}),{times:1});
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
    await page.route("**/v1/live",route=>route.fulfill({json:{subject:"alice",originalUploadFormats:["docx"]}}),{times:1});
    await page.locator("#liveShare").click();
    await page.getByRole("checkbox",{name:/original file/i}).check();
    const input=page.locator('dialog input[type="file"]'), refused=page.getByText("Nothing was uploaded.");
    await input.setInputFiles(fixture("agreement-en.pdf"));
    await refused.waitFor();
    // Even if DOCX is still allowed, the consent was for a different offer.
    await page.route("**/v1/live",route=>route.fulfill({json:{subject:"alice",originalUploadFormats:["docx","pdf"]}}),{times:1});
    await input.setInputFiles(fixture("Loom Yard.docx"));
    await page.getByText("Review the options and try again.").waitFor();
    const updated=page.getByRole("checkbox",{name:/original file.*DOCX, PDF/i});
    assert.equal(await updated.isChecked(),false);
    await updated.check();
    await page.route("**/v1/live",route=>route.fulfill({json:{subject:"alice",originalUploadFormats:[]}}),{times:1});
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

  for(const lang of ["en","ar"]) await t.test("a formula that a protected sheet hides never leaves the device in "+lang,async t=>{
    const {pack}=await import("../../workers/cloud-server/tests/office.ts");
    const {server,person,well}=await setup(t,browser), ar=lang==="ar";
    const rel=(id:string,type:string,target:string)=>`<Relationship Id="${id}" Type="http://x/${type}" Target="${target}"/>`;
    const book=(result:string)=>({name:"book.xlsx",mimeType:"application/octet-stream",buffer:Buffer.from(pack({
      "xl/workbook.xml":'<workbook><sheets><sheet name="S" sheetId="1" r:id="a"/></sheets></workbook>',
      "xl/_rels/workbook.xml.rels":"<Relationships>"+rel("a","worksheet","worksheets/sheet1.xml")+rel("b","styles","styles.xml")+"</Relationships>",
      "xl/styles.xml":'<styleSheet><cellXfs><xf/><xf><protection hidden="1"/></xf></cellXfs></styleSheet>',
      "xl/worksheets/sheet1.xml":`<worksheet><sheetData><row r="1"><c r="A1" s="1"><f>SECRET(1)</f>${result}</c><c r="B1"><f>SUM(1,2)</f><v>3</v></c></row></sheetData><sheetProtection sheet="1"/></worksheet>`}))});
    const page=await person("alice",lang,"jadawel"), input=page.locator('dialog input[type="file"]'), sent:string[]=[];
    page.on("request",req=>{ if(req.url()===server.origin+"/v1/live" && req.method()==="POST") sent.push(req.postData()??""); });
    await page.locator("#liveShare").click();
    await input.setInputFiles(book(""));
    await page.getByText(ar?/يخفي هذا المصنف صيغة ليست لها نتيجة محفوظة/:/hides a formula that has no saved result\. Nothing was uploaded/).waitFor();
    assert.deepEqual([sent.length,server.rooms.size],[0,0]);
    await input.setInputFiles(book("<v>7</v>"));
    await saved(page);
    assert.equal(await page.locator('[data-cell="0,0"]').textContent(),"7");
    assert.equal(await page.locator('[data-cell="0,1"]').textContent(),"=SUM(1,2)");
    assert.equal(sent.length,1);
    assert.match(sent[0],/SUM\(1,2\)/);
    assert.doesNotMatch(sent[0],/SECRET/);
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("an original from before hidden formulas were protected leads to a clean copy in "+lang,async t=>{
    const {pack,manifestDigest}=await import("../../workers/cloud-server/tests/office.ts");
    const {person,well}=await setup(t,browser), ar=lang==="ar", sheet="application/vnd.openxmlformats-officedocument.spreadsheetml.";
    const rel=(id:string,type:string,target:string)=>`<Relationship Id="${id}" Type="http://x/${type}" Target="${target}"/>`;
    const part=(name:string,type:string)=>`<Override PartName="/xl/${name}.xml" ContentType="${sheet}${type}+xml"/>`;
    const page=await person("alice",lang,"jadawel");
    await page.locator("#liveShare").click();
    await allowDownloads(page);
    await page.evaluate(()=>{
      const g=globalThis as any, manifest=JSON.parse(g.maktabManifest.json);
      manifest.workers.jadawel="/unused.js";
      g.maktabManifest={json:JSON.stringify(manifest)};
    });
    // The introduction tells the shared view from the original file.
    await page.getByText(ar?/لا يُظهر هذا العرض المشترك إلا نتائج الصيغ.*أما الملف الأصلي/:/shared view shows only the results of formulas.*An original file that you choose to share still contains them/).waitFor();
    await page.getByRole("checkbox",{name:ar?/الملف الأصلي/:/original file/i}).check();
    const parts={
      "[Content_Types].xml":`<Types><Default Extension="rels" ContentType="r"/>${part("workbook","sheet.main")}${part("styles","styles")}${part("worksheets/sheet1","worksheet")}</Types>`,
      "_rels/.rels":"<Relationships>"+rel("r","officeDocument","xl/workbook.xml")+"</Relationships>",
      "xl/workbook.xml":'<workbook><sheets><sheet name="S" sheetId="1" r:id="a"/></sheets></workbook>',
      "xl/_rels/workbook.xml.rels":"<Relationships>"+rel("a","worksheet","worksheets/sheet1.xml")+rel("b","styles","styles.xml")+"</Relationships>",
      "xl/styles.xml":'<styleSheet><cellXfs><xf/><xf><protection hidden="1"/></xf></cellXfs></styleSheet>',
      "xl/worksheets/sheet1.xml":'<worksheet><sheetData><row r="1"><c r="A1" s="1"><f>SECRET(1)</f><v>7</v></c></row></sheetData><sheetProtection sheet="1"/></worksheet>'}, book=Buffer.from(pack(parts));
    await page.locator('dialog input[type="file"]').setInputFiles({name:"book.xlsx",mimeType:"application/octet-stream",buffer:book});
    await saved(page);
    await page.locator("aside").getByText(ar?"الملف الأصلي":"Original file",{exact:true}).waitFor();
    await radio(page,"XLSX").click();
    let wrong:Record<string,string>={"manifest-digest":"0".repeat(64)};
    await page.route(/\/source$/,async route=>{
      const response=await route.fetch();
      await route.fulfill({response,headers:{...response.headers(),...wrong}});
    });
    const save=button(page,ar?"تصدير XLSX":"Export XLSX");
    const unverified=page.getByText(ar?"تعذّر التحقق من الملف الأصلي.":"The original file could not be verified.",{exact:true});
    // Hidden formulas alone do not explain a digest that matches nothing.
    await save.click();
    await unverified.waitFor();
    // This is the one that the file got while its formula was still shared.
    wrong={"manifest-digest":manifestDigest(book,"xlsx",Object.keys(parts),{app:"jadawel",nodes:[{ref:"1",kind:"sheet",attrs:{name:"S","c:0:0":"=SECRET(1)"}}]})};
    await save.click();
    await page.getByText(ar?/قبل حماية الصيغ المخفية.*احفظ نسخة بدون سجلّ.*وتلك النسخة محتويين على تلك الصيغ/:
      /shared before hidden formulas were protected.*Save a copy without history instead\. The shared document and that copy may still contain those formulas/).waitFor();
    await page.locator("#live-risk").getByText(ar?/بإصدار أقدم من مكتب.*أي نسخة منه/:/shared with an older version of Maktab.*any copy of it/).waitFor();
    assert.equal(await button(page,ar?"حفظ نسخة بدون سجلّ":"Save a copy without history").isEnabled(),true);
    // A file that is not the one that was shared is still refused as such.
    wrong={"source-sha256":"0".repeat(64)};
    await save.click();
    await unverified.waitFor();
    await well(page);
  });

  for(const lang of ["en","ar"]) await t.test("a local copy says what it does with hidden formulas in "+lang,async t=>{
    const {pack}=await import("../../workers/cloud-server/tests/office.ts");
    const {server,person,well}=await setup(t,browser), ar=lang==="ar", page=await person("alice",lang,"jadawel");
    const book=Buffer.from(pack({"content.xml":`<office:document-content><office:automatic-styles><style:style style:name="h" style:family="table-cell"><style:table-cell-properties style:cell-protect="hidden-and-protected"/></style:style></office:automatic-styles>
      <office:body><office:spreadsheet><table:table table:name="S" table:protected="true"><table:table-row><table:table-cell table:style-name="h" table:formula="of:=SECRET()" office:value-type="float" office:value="7"/></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>`}));
    await allowDownloads(page);
    await page.evaluate(data=>{
      const original=Uint8Array.from(atob(data),char=>char.charCodeAt(0));
      const head=new TextEncoder().encode(JSON.stringify({version:2,format:"ods",originalBytes:original.length,acknowledged:0,pending:0})+"\n");
      Object.assign(globalThis,{maktabLocalCopy:()=>new Uint8Array([...head,...original])});
    },book.toString("base64"));
    await page.locator("#liveShare").click();
    await page.getByText(ar?/الصيغة المختلفة.*فتحل النتائج محل الصيغ المخفية.*صيغة الملف المفتوح نفسها فتعطي الملف كاملًا، بما فيه صيغه المخفية/:
      /Another format.*Hidden formulas become their results.*already has gives the whole file, including its hidden formulas/).waitFor();
    const download=async(ext:string)=>{
      await page.getByLabel(ar?"صيغة التنزيل":"Download format",{exact:true}).selectOption(ext);
      const [file]=await Promise.all([page.waitForEvent("download"),button(page,ar?"تنزيل محلي":"Download locally").click()]);
      return readFileSync(await file.path());
    };
    assert.deepEqual(await download("ods"),book);
    assert.match((await download("csv")).toString(),/^"?7"?$/);
    assert.equal(server.rooms.size,0);
    await well(page);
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
    const deny=async(status:number)=>{
      await page.route(path,route=>route.fulfill({status,json:{}}),{times:1});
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
    assert.ok(sealed?before[1]===1 && before[2]===1:before[0]>0);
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
      assert.equal(room.store.row.rev,0);
    } else {
      await saved(page);
      assert.equal(server.stored(id).list()[0].text,copy);
    }
    assert.equal((await texts(page))[0],copy);
    if(!sealed) await draft("Another unsent edit");
    await deny(sealed?403:404);
    assert.match(await alert.innerText(),sealed?/no access/:/That did not work/);
    assert.deepEqual(await counts(),[0,0,0]);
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
    await alice.route("**/v1/live",route=>route.fulfill({json:{subject:"bob",originalUploadFormats:["docx"]}}),{times:1});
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
