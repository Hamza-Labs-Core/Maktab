import { crc32, deflateRawSync } from "node:zlib";

/** A small Office file, so that a test can say exactly what is in it. Other readers than ours also want to
 * know how large each part is. Without that, a test can see what happens to a file that does not say so. */
export function pack(parts:Record<string,string>,sized=false) {
  const bodies:Buffer[]=[], index:Buffer[]=[];
  let at=0;
  for(const [name,text] of Object.entries(parts)) {
    const file=Buffer.from(name), body=Buffer.from(text), data=deflateRawSync(body), sum=crc32(body), size=sized?body.length:0, head=Buffer.alloc(30), entry=Buffer.alloc(46);
    head.writeUInt32LE(0x04034b50,0); head.writeUInt16LE(8,8); head.writeUInt32LE(sum,14); head.writeUInt32LE(data.length,18); head.writeUInt32LE(size,22); head.writeUInt16LE(file.length,26);
    entry.writeUInt32LE(0x02014b50,0); entry.writeUInt16LE(8,10); entry.writeUInt32LE(sum,16); entry.writeUInt32LE(data.length,20); entry.writeUInt32LE(size,24); entry.writeUInt16LE(file.length,28); entry.writeUInt32LE(at,42);
    bodies.push(head,file,data); index.push(entry,file);
    at+=30+file.length+data.length;
  }
  const end=Buffer.alloc(22), list=Buffer.concat(index);
  end.writeUInt32LE(0x06054b50,0); end.writeUInt16LE(Object.keys(parts).length,10); end.writeUInt32LE(list.length,12); end.writeUInt32LE(at,16);
  return new Uint8Array(Buffer.concat([...bodies,list,end]));
}
