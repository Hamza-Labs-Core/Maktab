import { createHash } from "node:crypto";
import { crc32, deflateRawSync } from "node:zlib";

/** A small Office file, so that a test can say exactly what is in it. Other readers than ours also want to
 * know how large each part is, and go by the number of parts on this disk, which is another one than that of all
 * parts. They see no part at all where it is missing. Without `sized` a test can see what happens to a file that
 * does not say all that. */
export function pack(parts:Record<string,string>,sized=false) {
  const bodies:Buffer[]=[], index:Buffer[]=[];
  let at=0;
  for(const [name,text] of Object.entries(parts)) {
    const file=Buffer.from(name), body=Buffer.from(text), data=deflateRawSync(body), sum=crc32(body), size=sized?body.length:0, version=sized?20:0, day=sized?33:0, head=Buffer.alloc(30), entry=Buffer.alloc(46);
    head.writeUInt32LE(0x04034b50,0); head.writeUInt16LE(version,4); head.writeUInt16LE(8,8); head.writeUInt16LE(day,12); head.writeUInt32LE(sum,14); head.writeUInt32LE(data.length,18); head.writeUInt32LE(size,22); head.writeUInt16LE(file.length,26);
    entry.writeUInt32LE(0x02014b50,0); entry.writeUInt16LE(version,4); entry.writeUInt16LE(version,6); entry.writeUInt16LE(8,10); entry.writeUInt16LE(day,14); entry.writeUInt32LE(sum,16); entry.writeUInt32LE(data.length,20); entry.writeUInt32LE(size,24); entry.writeUInt16LE(file.length,28); entry.writeUInt32LE(at,42);
    bodies.push(head,file,data); index.push(entry,file);
    at+=30+file.length+data.length;
  }
  const end=Buffer.alloc(22), list=Buffer.concat(index), count=Object.keys(parts).length;
  end.writeUInt32LE(0x06054b50,0); end.writeUInt16LE(sized?count:0,8); end.writeUInt16LE(count,10); end.writeUInt32LE(list.length,12); end.writeUInt32LE(at,16);
  return new Uint8Array(Buffer.concat([...bodies,list,end]));
}

/** The digest that came with a shared original, worked out here and not by the code that is tested. `doc` is
 * what was shared of it then, and `parts` are the names of all parts of the file. */
export function manifestDigest(bytes:Uint8Array,format:string,parts:string[],doc:{app:string,nodes:object[]}) {
  const sha256=(data:string|Uint8Array)=>createHash("sha256").update(data).digest("hex");
  return sha256(JSON.stringify({version:1,format,sha256:sha256(bytes),size:bytes.length,parts:[...parts].sort(),visible:sha256(JSON.stringify(doc))}));
}
