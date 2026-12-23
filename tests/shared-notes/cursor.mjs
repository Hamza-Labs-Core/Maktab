// Use the browser's text layout for wrapping, bidirectional runs and UTF-16
// selection offsets. The mirror is temporary and never receives keyboard input.
export function remoteCursor(area, writer) {
  const caret = document.createElement("div");
  caret.id = "remoteCursor";
  caret.setAttribute("aria-hidden", "true");
  const color = writer === 2 ? "#13725e" : "#7146bc";
  caret.style.cssText = `position:fixed;pointer-events:none;z-index:4;width:2px;background:${color}`;
  const label = document.createElement("span");
  label.style.cssText = `position:absolute;bottom:100%;background:${color};color:white;padding:2px 7px;
    border-radius:4px 4px 4px 0;font:600 12px/17px Alexandria,sans-serif;white-space:nowrap`;
  caret.append(label);
  document.body.append(caret);
  caret.hidden = true;
  let offset;
  function draw() {
    caret.hidden = true;
    if (offset == null || offset > area.value.length || !area.isConnected)
      return;
    const mirror = document.createElement("div");
    const style = getComputedStyle(area);
    const box = area.getBoundingClientRect();
    mirror.style.cssText =
      "position:fixed;visibility:hidden;white-space:pre-wrap;overflow-wrap:break-word";
    for (const prop of [
      "direction",
      "unicodeBidi",
      "fontSize",
      "fontWeight",
      "fontFamily",
      "fontStyle",
      "lineHeight",
      "letterSpacing",
      "wordSpacing",
      "textAlign",
      "tabSize",
      "padding",
    ])
      mirror.style[prop] = style[prop];
    Object.assign(mirror.style, {
      boxSizing: "border-box",
      width: area.clientWidth + "px",
      top: box.top + area.clientTop - area.scrollTop + "px",
      left: box.left + area.clientLeft - area.scrollLeft + "px",
    });
    let remaining = offset,
      target;
    for (const line of area.value.split("\n")) {
      const paragraph = document.createElement("div");
      paragraph.dir = "auto";
      paragraph.textContent = line || "\u200b";
      mirror.append(paragraph);
      if (remaining <= line.length) {
        target = paragraph;
        break;
      }
      remaining -= line.length + 1;
    }
    document.body.append(mirror);
    const range = document.createRange();
    range.setStart(target.firstChild, remaining);
    // WebKit can return an empty rectangle for a collapsed end-of-line
    // range. A zero-width marker gives the actual logical insertion edge.
    const marker = document.createElement("span");
    marker.textContent = "\u200b";
    range.insertNode(marker);
    const point = marker.getBoundingClientRect();
    mirror.remove();
    if (
      point.top < box.top ||
      point.bottom > box.bottom ||
      point.left < box.left ||
      point.left > box.right
    )
      return;
    label.textContent =
      document.documentElement.lang === "ar"
        ? "كاتب " + (writer - 1)
        : "Writer " + (writer - 1);
    label.style.left = point.left + 85 > box.right ? "-75px" : "0";
    Object.assign(caret.style, {
      left: point.left + "px",
      top: point.top + "px",
      height: Math.max(18, point.height) + "px",
    });
    caret.dataset.offset = String(offset);
    caret.hidden = false;
  }
  area.addEventListener("scroll", draw);
  window.addEventListener("resize", draw);
  return (pos) => {
    offset = pos;
    draw();
  };
}
