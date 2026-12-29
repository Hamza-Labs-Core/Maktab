import { edit, merge } from "./live-model.mjs";

// Serialize local journal writes with server acknowledgments. Only the queue
// head is in flight. A lost acknowledgment reuses the original operation ID.
export class Replica {
  constructor(store,send,status,queue=[]) {
    Object.assign(this,{store,send,status,queue,fields:{},sent:null});
  }
  flush() {
    const event=this.queue[0];
    if(event && event.id!==this.sent && this.send(event)!==false) this.sent=event.id;
  }
  async write(target,value,displayed=this.fields[target]) {
    if(!["owner","editor"].includes(this.role)) throw Error("denied");
    const field=this.fields[target];
    if(displayed.text===value) {
      this.status(this.queue.length?"local":"saved");
      return displayed;
    }
    // The latest received snapshot may still be in the UI event queue.
    // Name only characters that were actually displayed to this writer.
    const action=edit(target,displayed,value);
    const copy=merge(field,action);
    await this.push(action);
    this.fields[target]=copy;
    return displayed===field?copy:merge(displayed,action);
  }
  async push(event) {
    const queue=[...this.queue,event];
    await this.store(queue);
    this.queue=queue;
    this.status("local");
    this.flush();
  }
  async receive(snapshot) {
    const ack=this.queue[0]?.id;
    if(ack && snapshot.ack===ack) {
      await this.store(this.queue.slice(1));
      this.queue.shift();
      this.sent=null;
    }
    this.role=snapshot.role;
    this.fields=structuredClone(snapshot.fields);
    for(const e of this.queue) {
      if(e.kind!=="edit") continue;
      if(!["owner","editor"].includes(this.role)) throw Error("denied");
      const f=this.fields[e.target];
      // The change may already be committed when reconnecting after a lost ACK.
      if(!f.ids.includes(e.id+".0")) this.fields[e.target]=merge(f,e);
    }
    this.status(this.queue.length?"local":"saved");
    this.flush();
  }
}
