// The DOM counts UTF-16 units. The SDK indexes Unicode scalars.
export function scalar(text, offset) {
  return Array.from(text.slice(0, offset)).length;
}
export function units(text, index) {
  return Array.from(text).slice(0, index).join("").length;
}

// Anchor either side of a boundary to a surviving CRDT character. Selection
// starts follow the next character, ends stay with the previous one.
export function boundary(ids, offset, positions, size, right = true) {
  if (right) {
    for (let i = offset; i < ids.length; i++)
      if (positions.has(ids[i])) return positions.get(ids[i]);
    return size;
  }
  for (let i = offset - 1; i >= 0; i--)
    if (positions.has(ids[i])) return positions.get(ids[i]) + 1;
  return 0;
}

// Retain the actual pre-input range even when surrounding text repeats.
// For collapsed Backspace/Delete the browser selects a grapheme internally.
export function inputRange(before, after, { start, end, type }, caret) {
  if (start === end && type.startsWith("delete")) {
    start = caret;
    end = start + before.length - after.length;
  }
  const stop = after.length - (before.length - end);
  if (
    stop < start ||
    before.slice(0, start) !== after.slice(0, start) ||
    before.slice(end) !== after.slice(stop)
  )
    throw Error("Unrecognized input range");
  return {
    from: scalar(before, start),
    to: scalar(before, end),
    text: after.slice(start, stop),
  };
}
