// Exercise the actual panel and module worker. Only the database and identity
// service are replaced by an in-memory, loopback-only transport for this test.
import { test } from "node:test";
import { strict as assert } from "node:assert";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { once } from "node:events";
import { WebSocketServer, WebSocket } from "ws";
import { chromium, firefox, webkit } from "playwright";
import { STRICT_CSP } from "../../workers/edge-gateway/src/shell.ts";
import { apply, initial, project, protocol } from "../../workers/cloud-server/src/live.ts";

const room=crypto.randomUUID();
const path="/v1/live/"+room;
const script = 'import {mount} from "/live.mjs";mount("/live-worker.mjs", document.querySelector("button"));';
const assets=new Map([["/start.mjs",script]]);
for(const name of ["live","live-worker","live-model","replica"]){
  assets.set("/"+name+".mjs",readFileSync("crates/maktab-web/js/"+name+".mjs","utf8"));
}

async function host(){
  assert.equal(process.env.MAKTAB_LOCAL_SHARED,"1");
  const state=initial("nosos",{body:"ب"});
  const clients=new Map();
  const errors=[];
  const server=createServer((req,res)=>{
    if(req.headers.host!==authority || req.method!=="GET") return res.writeHead(403).end();
    res.setHeader("Content-Security-Policy",STRICT_CSP);
    res.setHeader("Cache-Control","no-store");
    if(req.url===path+"/projection") return res.writeHead(200,{"Content-Type":"application/json"}).end("{}");
    if(req.url==="/en" || req.url==="/ar"){
      const lang=req.url.slice(1);
      return res.writeHead(200,{"Content-Type":"text/html; charset=utf-8"}).end(
        '<!doctype html><html lang="'+lang+'"><button>Share</button><script type="module" src="/start.mjs"></script></html>');
    }
    if(!assets.has(req.url)) return res.writeHead(404).end();
    res.writeHead(200,{"Content-Type":"text/javascript; charset=utf-8"}).end(assets.get(req.url));
  });
  server.listen(0,"127.0.0.1");
  await once(server,"listening");
  const authority="127.0.0.1:"+server.address().port;
  const origin="http://"+authority;
  let offline=false;
  const sockets=new WebSocketServer({server,path:path+"/room",verifyClient:()=>!offline});
  const send=(socket,obj)=>{
    if(socket.readyState===WebSocket.OPEN) socket.send(Buffer.from(JSON.stringify(obj)));
  };
  const snapshot=(socket,ack?)=>send(socket,{kind:"snapshot",...project(state,"editor"),ack});
  sockets.on("connection",(socket,req)=>{
    if(req.headers.origin!==origin || socket.protocol!==protocol) return socket.close(4003);
    const actor=crypto.randomUUID();
    clients.set(socket,actor);
    socket.on("close",()=>clients.delete(socket));
    socket.on("message",(data,binary)=>{
      try {
        assert.ok(binary);
        const e=JSON.parse(data.toString());
        const presence=apply(state,e,actor,"editor");
        for(const s of clients.keys()) {
          if(!presence) snapshot(s,s===socket?e.id:undefined);
          else if(s!==socket) send(s,presence);
        }
      } catch {
        errors.push("frame rejected");
        socket.close(1003);
      }
    });
    snapshot(socket);
  });
  return {origin,clients,errors,state,disconnect(){offline=true;},resume(){offline=false;},close(){
    for(const socket of clients.keys()) socket.terminate();
    sockets.close();
    server.closeAllConnections();
    server.close();
  }};
}

for(const engine of [chromium,firefox,webkit]){
  test(engine.name()+" shares Arabic text, anchored comments, presence and revocation through the lazy worker",
    {timeout:90000},async t=>{
      const server=await host();
      t.after(()=>server.close());
      const browser=await engine.launch();
      t.after(()=>browser.close());
      const pages=[];
      for(const lang of ["en","ar","en"]){
        const page=await browser.newPage();
        page.setDefaultTimeout(15000);
        await page.goto(server.origin+"/"+lang+"#live/"+room);
        await page.locator("dialog textarea").waitFor();
        pages.push(page);
      }
      assert.equal(server.clients.size,3);
      // Wait for each remote paint before the next writer uses its field.
      for(const [i,word] of ["س","م"," الله"].entries()){
        const area=pages[i].locator("dialog textarea");
        const next=await area.inputValue()+word;
        await area.fill(next);
        for(const page of pages) await page.waitForFunction(text=>
          document.querySelector("dialog textarea")?.value===text &&
          ["Saved","تم الحفظ"].includes(document.querySelector("output")?.textContent),next);
      }
      assert.equal(server.state.fields.body.text,"بسم الله");
      const [a,b,c]=pages;
      await a.locator("textarea").evaluate(field=>{
        field.focus();
        field.setSelectionRange(4,8);
        field.dispatchEvent(new Event("select"));
      });
      await b.locator(".live-selection mark").filter({hasText:"الله"}).first().waitFor();
      await a.getByPlaceholder("Comment on selection").fill("ملاحظة");
      await a.getByRole("button",{name:"Comment",exact:true}).click();
      await b.locator("article").getByText("ملاحظة").waitFor();
      assert.equal(server.state.comments[0].anchor.start,4);
      // A real module-worker socket is interrupted during an edit. Reload the
      // same tab so that only the encrypted IndexedDB queue can recover it.
      const last=[...server.clients.keys()][2];
      server.disconnect();
      last.terminate();
      await c.locator("output").filter({hasText:"Offline"}).waitFor();
      await c.locator("textarea").fill("بسم الله!");
      await c.waitForFunction(async()=>{
        const db=await new Promise<IDBDatabase>((resolve,reject)=>{
          const request=indexedDB.open("maktab-live");
          request.onsuccess=()=>resolve(request.result);
          request.onerror=reject;
        });
        const count=db.transaction("pending").objectStore("pending").count();
        const stored=await new Promise<boolean>(resolve=>{count.onsuccess=()=>resolve(count.result>0);});
        db.close();
        return stored;
      });
      await c.reload();
      server.resume();
      for(const page of pages) await page.waitForFunction(()=>
        document.querySelector("dialog textarea")?.value==="بسم الله!" &&
        ["Saved","تم الحفظ"].includes(document.querySelector("output")?.textContent));
      const third=[...server.clients.keys()].at(-1);
      third.close(4003);
      await c.locator("output").filter({hasText:"No longer shared"}).waitFor();
      assert.equal(await c.locator("textarea").evaluate(el=>el.readOnly),true);
      assert.deepEqual(server.errors,[]);
    });
}
