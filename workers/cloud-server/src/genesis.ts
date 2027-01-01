import { bounded, payload } from "./room.ts";
import { LIMITS, Model } from "../../../crates/maktab-web/js/live-document.mjs";
import { inspectSource } from "../../../crates/maktab-web/js/live-files.mjs";

/** Derive the visible nodes from the package, without trusting a second client payload. */
async function readUpload(req:Request) {
  if(req.headers.get("content-type")==="application/octet-stream") {
    if(req.headers.get("import-profile")!=="native-review") throw Error("body");
    const bytes=new Uint8Array(await (await bounded(req,LIMITS.bytes)).arrayBuffer());
    const {doc,source}=await inspectSource(bytes,req.headers,LIMITS.bytes).catch((error:unknown)=>{
      if(error instanceof Error && (error.message==="too_large" || error.message==="413"))
        throw Object.assign(Error("size"),{code:"MK413"});
      throw Error("body");
    });
    return {doc,source};
  }
  const doc=await payload(req,LIMITS.bytes*2);
  if((doc.importProfile??"visible-only")!=="visible-only" || doc.source!==undefined) throw Error("body");
  return {doc,source:undefined};
}

/** Browser fixtures and the Worker accept the same uploads and enforce the same limits. */
export async function genesis(req:Request,loro:any) {
  const {doc:{app,nodes,revision},source}=await readUpload(req);
  const id=crypto.randomUUID();
  let model;
  try { model=await Model.create(loro,id,{app,nodes,revision}); } catch { throw Error("body"); }
  if(model.full) throw Object.assign(Error("size"),{code:"MK413"});
  const copy=model.snapshot();
  return {id,app,model,copy,source};
}
