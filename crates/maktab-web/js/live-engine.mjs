// The export session speaks maktab-protocol/web/frame v1. One outstanding request,
// one engine, no journal or document state carried across exports or verification.
const engines={nosos:1,wathaeq:2,jadawel:3,rosoom:4,shara2e7:5};
const formats={pdf:1,docx:2,odt:3,xlsx:4,ods:5,pptx:7,odp:8,xfdf:16,vsdx:17,drawio:40};
const utf=new TextEncoder(), decode=new TextDecoder("utf-8",{fatal:true});
const check=(ok,why="worker")=>{if(!ok) throw Error(why);};
const number=(size,write,value)=>{
  const bytes=new Uint8Array(size);
  new DataView(bytes.buffer)[write](0,value,true);
  return bytes;
};
const u16=n=>number(2,"setUint16",n), u32=n=>number(4,"setUint32",n), u64=n=>number(8,"setBigUint64",n);
// The frame decoder rejects negative zero and angles that round up to 360 in f32.
export function sceneFloat(value) {
  const n=Math.fround(value);
  check(Number.isFinite(n),"invalid");
  return number(4,"setFloat32",n===0?0:n);
}
export function sceneAngle(value) {
  const angle=Math.fround(((value%360)+360)%360);
  return sceneFloat(angle>=360?0:angle);
}
const hex=s=>Uint8Array.from(s.match(/../g),pair=>parseInt(pair,16));
const random=()=>crypto.getRandomValues(new Uint8Array(16));
function join(...parts) {
  const data=parts.map(p=>typeof p==="number"?Uint8Array.of(p):p);
  const out=new Uint8Array(data.reduce((len,p)=>len+p.length,0));
  check(out.length<=256*1024,"413");
  let at=0;
  for(const p of data){out.set(p,at);at+=p.length;}
  return out;
}
const string=s=>{const bytes=utf.encode(s);return join(u32(bytes.length),bytes);};
class Reader {
  constructor(header){this.bytes=new Uint8Array(header);this.view=new DataView(header);this.at=0;}
  skip(n){const at=this.at;this.at+=n;check(this.at<=this.bytes.length);return at;}
  take(n){return this.bytes.subarray(this.skip(n),this.at);}
  byte(){return this.view.getUint8(this.skip(1));}
  int(){return this.view.getUint32(this.skip(4),true);}
  id(){return this.view.getBigUint64(this.skip(8),true);}
  text(){return decode.decode(this.take(this.int()));}
  option(n){if(this.byte()) this.skip(n);}
  same(bytes){check(this.take(bytes.length).every((b,i)=>b===bytes[i]));}
}

// Keep the identifiers returned by Inspect and SlideDetail as u64 throughout.
// The live refs and display order alone are never valid worker identifiers.
function diagram(r) {
  check(r.byte()===1);
  r.skip(5);
  check(r.byte() && !r.byte() && !r.byte(),"loss");
  r.text(); r.text(); r.skip(3);
  check(!r.byte(),"loss");
  function look() {
    if(!r.byte()) return;
    r.skip(5); r.option(3); r.option(3); r.skip(6);
    if(r.byte()) {
      if(r.byte()) r.text();
      r.skip(5);
      for(let i=0;i<4;i++) r.option(1);
    }
  }
  const pages=[];
  for(let left=r.int();left;left--) {
    const page=r.int(), items=[];
    r.text(); r.skip(9);
    for(let n=r.int();n;n--) {
      const target=join(1,u32(page),u64(r.id()));
      r.skip(22);
      items.push({target,text:r.text(),kind:"node"});
      r.skip(2); look();
    }
    for(let n=r.int();n;n--) {
      const target=join(2,u32(page),u64(r.id()));
      for(let i=0;i<2;i++) if(r.byte()){r.skip(8);if(r.byte()===7) r.skip(12);}
      r.skip(8*r.int());
      items.push({target,text:r.text(),kind:"connector"});
      r.skip(2); look();
    }
    pages.push({page,items});
  }
  return pages;
}
async function deck(r,ask,rebuilt) {
  check(r.byte()===2);
  r.skip(5);
  check(r.byte() && !r.byte() && !r.byte() && (!r.byte() || rebuilt),"loss");
  r.skip(11);
  const pages=[];
  for(let n=r.int();n;n--) {
    const slide=r.id(), page=r.int(), items=[];
    r.skip(1); r.text(); r.skip(2);
    const count=r.int(), detail=await ask(40,join(5,u64(slide)));
    check(detail.byte()===4 && detail.id()===slide);
    detail.skip(5); detail.text(); detail.skip(1); detail.text();
    check(detail.int()===count,"loss");
    for(let i=0;i<count;i++) {
      const target=join(3,u64(slide),u64(detail.id()));
      detail.skip(20);
      items.push({target,kind:"shape",text:detail.text()});
      detail.skip(3);
      if(detail.byte()) {
        for(let n=0;n<2;n++) if(detail.byte()) detail.text();
        detail.skip(5);
        for(const bytes of [1,1,1,3,1,3,1,3]) detail.option(bytes);
        detail.skip(5);
      }
      if(detail.byte()){detail.text();detail.text();}
    }
    pages.push({slide,page,items});
  }
  return pages;
}

export async function engine(app,format,bytes,work) {
  const manifest=JSON.parse(globalThis.maktabManifest.json), path=manifest.workers[app];
  const base=manifest.packs.find(p=>p.id==="base");
  check(manifest.protocolVersion===1 && engines[app] && formats[format] && base &&
    Object.hasOwn(manifest.assets,path) && Object.hasOwn(manifest.assets,base.path));
  const worker=new Worker(path,{type:"module"}), session=random();
  let request=0, rev=0;
  function receive(message) {
    return new Promise((resolve,reject)=>{
      const fail=()=>{clearTimeout(timer);reject(Error("worker"));};
      const timer=setTimeout(fail,60000);
      worker.onerror=worker.onmessageerror=fail;
      worker.onmessage=({data})=>{clearTimeout(timer);resolve(data);};
      if(message) worker.postMessage(message,message.payload?[message.header,message.payload]:[message.header]);
    });
  }
  async function ask(tag,body,payload) {
    const head=join(u16(1),session,u32(1),u32(++request));
    const header=join(head,u32(rev),u32(1),tag,body).buffer;
    const answer=await receive({header,payload});
    check(answer.header instanceof ArrayBuffer && answer.header.byteLength<=256*1024);
    const r=new Reader(answer.header);
    r.same(head);
    const next=r.int();
    check(r.int()===1 && r.byte()===tag,"unsafe");
    if(tag===5) {
      r.same(body.subarray(0,16));
      check(next===rev+1 && r.int()===next);
      rev=next;
    } else check(next===rev);
    if(tag!==9) return r;
    check(answer.payload instanceof ArrayBuffer && r.int()===answer.payload.byteLength && r.at===r.bytes.length);
    return new Uint8Array(answer.payload);
  }
  const apply=(...command)=>ask(5,join(random(),...command));
  try {
    check((await receive()).booted===1);
    const release=new Uint8Array(32);
    // `engine_release` of the protocol.
    release.set(utf.encode(manifest.release+(app==="jadawel"?"+results":"")));
    const hello=join(engines[app],release);
    (await ask(1,join(hello,0))).same(hello);
    const pack=await fetch(base.path,{credentials:"omit",redirect:"error"});
    check(pack.ok);
    const key=join(u16(base.schema),1,u32(base.version),u32(base.brLen),u32(base.rawLen),hex(base.brSha256),hex(base.rawSha256));
    check((await ask(2,key,await pack.arrayBuffer())).byte()===1);
    const meta=await ask(3,join(formats[format],u32(bytes.length)),bytes.slice().buffer);
    check(meta.byte()===formats[format]);
    return await work({
      blocks:meta.int(),
      export:ext=>ask(9,join(formats[ext])),
      cell:(sheet,row,col,input)=>apply(3,u32(sheet),u32(row),u32(col),string(input)),
      text:(cell,block,start,end,value)=>apply(cell?join(9,...cell.map(u32)):[],1,u32(block),u32(start),u32(end),string(value)),
      style:(cell,block,start,end,marks)=>apply(cell?join(9,...cell.map(u32)):[],5,3,u32(block),u32(start),u32(end),
        ...["bold","italic","underline"].map(key=>marks[key]==="true"?2:1)),
      annotate:xfdf=>apply(2,7,string(xfdf)),
      async checkLosses() {
        const report=await ask(40,join(8,0));
        check(report.byte()===6 && !report.text(),"loss");
      },
      async scene(rebuilt) {
        if(app==="shara2e7") await apply(40,17);
        const info=await ask(40,join(1));
        return app==="rosoom"?diagram(info):deck(info,ask,rebuilt);
      },
      insertSlide:after=>apply(40,10,after===undefined?join(0):join(1,u64(after)),1,0),
      deleteSlide:id=>apply(40,12,u64(id)),
      hide:(slide,hidden)=>apply(40,14,u64(slide),+hidden),
      label:(target,text,dir)=>apply(40,4,target,string(text),dir==="rtl"?2:dir==="ltr"?1:0),
      resize:(target,rect)=>apply(40,2,target,...rect.map(sceneFloat)),
      rotate:(target,angle)=>apply(40,3,target,sceneAngle(angle)),
      remove:target=>apply(40,6,target),
      add:({page,slide},rect,text,rtl,shape)=>{
        const kind={rect:1,roundRect:2,ellipse:3,diamond:4}[shape]??1;
        return slide===undefined?apply(40,5,u32(page),kind,...rect.map(sceneFloat),string(text),rtl?2:1):
          apply(40,15,u64(slide),kind+1,...rect.map(sceneFloat),string(text),+rtl);
      },
    });
  } finally {worker.terminate();}
}
