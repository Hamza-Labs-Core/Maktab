import { stageRelease } from "../../edge-gateway/scripts/stage-release.ts";
import assert from "node:assert/strict";
import { test } from "node:test";
import { join } from "node:path";
import { mkdtempSync, readFileSync, writeFileSync, rmSync, mkdirSync } from "node:fs";
import { capture, anchor } from "../../../crates/maktab-web/js/live.mjs";

test("sharing is opt in, with pinned lazy assets and no collaboration model in cold files",t=>{
  mkdirSync("target",{recursive:true});
  const dir=mkdtempSync(join("target","live-"));
  t.after(()=>rmSync(dir,{recursive:true,force:true}));
  writeFileSync(join(dir,"maktab-web.js"),"export default async function init(){}");
  writeFileSync(join(dir,"maktab-web_bg.wasm"),Buffer.from([0,97,115,109,1,0,0,0]));
  const manifest=stageRelease(dir,join(dir,"out"),undefined,true);
  const lazy=Object.keys(manifest.assets).filter(path=>path.includes("/live-"));
  assert.ok(lazy.length>=5);
  const boot=readFileSync(join(dir,"out",manifest.launcher.find(p=>p.includes("/launcher."))),"utf8");
  assert.match(boot,/onclick=.*openLive/);
  assert.doesNotMatch(boot,/^\(await import\(".*live-panel/m);
  for(const path of lazy) {
    assert.ok(!manifest.launcher.includes(path));
    const contents=readFileSync(join(dir,"out",path),"utf8");
    assert.doesNotMatch(contents,/from "\.\//);
    assert.doesNotMatch(contents,/\.innerHTML|eval\(/);
  }
});
test("selection uses scalars, each app has a stable collaboration target",()=>{
  const box={value:"🙂ب",selectionStart:2,selectionEnd:3};
  assert.deepEqual(anchor("1",box),{target:"1",start:1,end:2});
  const fake={
    "#editorSurface":box,
    "#sheetFormulaInput":box,
    "#jadawelWorkspace":{dataset:{sheetActive:"B4"}},
    '.sheet-tab[aria-selected="true"]':{dataset:{sheetTab:"32"}},
    ".pdf-org-item.active[data-slot-id]":{dataset:{slotId:"a0"}},
    "#sceneText":box,
    ".scene-text:not([hidden])[data-text]":{dataset:{text:"41.3"}},
  };
  for (const app of ["nosos","jadawel","shara2e7","rosoom","wathaeq"]) {
    const found=capture(app,selector=>fake[selector]);
    assert.ok(found?.target);
    if(app!=="wathaeq") assert.equal(found?.input,box);
  }
});

test("a hidden or read-only input never becomes the source of a share",()=>{
  for(const box of [{hidden:true},{readOnly:true},{disabled:true}]) {
    const get=key=>key==="#editorSurface"?box:null;
    assert.equal(capture("nosos",get),undefined);
  }
  const rich={dataset:{block:"5",cell:"5,2,3"}};
  assert.equal(capture("nosos",s=>s.includes("enginePanel")?{}:rich).target,"paragraph.5.cell.5.2.3");
});
