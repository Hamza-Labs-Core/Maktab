import { deflateRawSync } from "node:zlib";

/** A small Office file, so that a test can say exactly what is in it. */
export function pack(parts:Record<string,string>) {
  const bodies:Buffer[]=[], index:Buffer[]=[];
  let at=0;
  for(const [name,text] of Object.entries(parts)) {
    const file=Buffer.from(name), data=deflateRawSync(Buffer.from(text)), head=Buffer.alloc(30), entry=Buffer.alloc(46);
    head.writeUInt32LE(0x04034b50,0); head.writeUInt16LE(8,8); head.writeUInt32LE(data.length,18); head.writeUInt16LE(file.length,26);
    entry.writeUInt32LE(0x02014b50,0); entry.writeUInt16LE(8,10); entry.writeUInt32LE(data.length,20); entry.writeUInt16LE(file.length,28); entry.writeUInt32LE(at,42);
    bodies.push(head,file,data); index.push(entry,file);
    at+=30+file.length+data.length;
  }
  const end=Buffer.alloc(22), list=Buffer.concat(index);
  end.writeUInt32LE(0x06054b50,0); end.writeUInt16LE(Object.keys(parts).length,10); end.writeUInt32LE(list.length,12); end.writeUInt32LE(at,16);
  return new Uint8Array(Buffer.concat([...bodies,list,end]));
}
