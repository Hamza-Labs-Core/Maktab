import { stageRelease } from "../../edge-gateway/scripts/stage-release.ts";
import assert from "node:assert/strict";
import { test } from "node:test";
import { join } from "node:path";
import { existsSync, mkdtempSync, readFileSync, writeFileSync, rmSync, mkdirSync } from "node:fs";

function stage(t:any,live:boolean) {
  mkdirSync("target",{recursive:true});
  const dir=mkdtempSync(join("target","live-")), out=join(dir,"out");
  t.after(()=>rmSync(dir,{recursive:true,force:true}));
  writeFileSync(join(dir,"maktab-web.js"),"export default async function init(){}");
  writeFileSync(join(dir,"maktab-web_bg.wasm"),Buffer.from([0,97,115,109,1,0,0,0]));
  const manifest=stageRelease(dir,out,undefined,live);
  const boot=manifest.launcher.find(path=>path.includes("/launcher."))!;
  return {manifest,read:(path:string)=>readFileSync(join(out,path),"utf8"),has:(path:string)=>existsSync(join(out,path)),boot};
}

test("sharing is opt in, and everything of it is pinned and outside the cold files",t=>{
  const {manifest,read,has,boot}=stage(t,true), plain=stage(t,false);
  const lazy=Object.keys(manifest.assets).filter(path=>path.includes("/live-"));
  assert.deepEqual(Object.keys(plain.manifest.assets).filter(path=>path.includes("/live-")),[]);
  // Only the small start script is another one. The cold start carries nothing else of it.
  assert.deepEqual(manifest.launcher.filter(path=>path!==boot),plain.manifest.launcher.filter(path=>path!==plain.boot));
  assert.ok(read(boot).length-plain.read(plain.boot).length<1500);
  for(const part of ["wire","document","engine","files","journal","session","view","panel","loro","loro-glue"])
    assert.equal(lazy.filter(path=>new RegExp(`/live-${part}\\.[a-f0-9]{12}\\.js$`).test(path)).length,1,part);
  assert.equal(lazy.filter(path=>path.endsWith(".wasm")).length,1);
  for(const path of lazy.filter(path=>path.endsWith(".js"))) {
    const contents=read(path);
    // Every import names a file of this release by its contents.
    for(const [,,from] of contents.matchAll(/(?:\bfrom|^import)\s*(["'])((?:\.|\/)[^"']*)\1/gm)) {
      assert.match(from,/^\/assets\/live-[a-z0-9-]+\.[a-f0-9]{12}\.js$/,path);
      assert.ok(has(from),from);
    }
    assert.doesNotMatch(contents,/\.innerHTML|\beval\(|sourceMappingURL/,path);
  }
  for(const [path] of read(boot).matchAll(/\/assets\/[^"]+/g)) assert.ok(has(path),path);
  assert.match(read(boot),/onclick=openLive/);
});
