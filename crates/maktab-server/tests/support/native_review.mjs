// What the reader of the browser and the Worker says about each DOCX named on the command
// line. `native_review.rs` compares the server's own reader with it.
import { readFileSync } from "node:fs";
import { inspectSource, nativeSource } from "../../../maktab-web/js/live-files.mjs";

const found=[];
for(const path of process.argv.slice(2)) {
  const bytes=new Uint8Array(readFileSync(path));
  try {
    const {headers}=await nativeSource(bytes,"docx");
    // The Worker's own check, with its limit.
    const {doc}=await inspectSource(bytes,new Headers(headers),25000000);
    found.push({source:headers["source-sha256"],manifest:headers["manifest-digest"],document:JSON.stringify(doc)});
  } catch(error) { found.push({refused:error.message}); }
}
process.stdout.write(JSON.stringify(found));
