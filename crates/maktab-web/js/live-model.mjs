// Scalar offsets keep an Arabic mark or surrogate pair intact. Deletions name
// only the characters the author actually saw, so concurrent inserts survive.
export function edit(target, field, value, id = crypto.randomUUID()) {
  const before = [...field.text], after = [...value];
  let start = 0, tail = 0;
  while (start < Math.min(before.length, after.length) && before[start] === after[start]) start++;
  while (tail < Math.min(before.length, after.length) - start &&
         before[before.length-1-tail] === after[after.length-1-tail]) tail++;
  return { kind:"edit", id, target, after:field.ids[start-1] ?? null,
    remove:field.ids.slice(start,before.length-tail), insert:after.slice(start,after.length-tail).join("") };
}

export function merge(field, delta) {
  const at = delta.after === null ? 0 : field.ids.indexOf(delta.after) + 1;
  if (delta.after !== null && !at) throw Error("detached");
  const removed = new Set(delta.remove);
  const text = [...field.text], ids = [], chars = [];
  for (let i=0; i<=text.length; i++) {
    if (i === at) {
      let n = 0;
      for (const c of delta.insert) {
        ids.push(delta.id + "." + n++);
        chars.push(c);
      }
    }
    if (i < text.length && !removed.has(field.ids[i])) {
      ids.push(field.ids[i]);
      chars.push(text[i]);
    }
  }
  return {ids, text:chars.join("")};
}

// Carry only stable character IDs across the network, never the selected words.
export function pin(field,range) {
  const {start,end}=range;
  if(start===end) return start ? {...range,left:field.ids[start-1]} : range;
  return {...range,first:field.ids[start],last:field.ids[end-1]};
}
