// Computed colours include inherited text, nested bands, and selected tabs.
() => {
  function luminance(color) {
    const [r,g,b] = color.match(/\d+/g).map(Number).map(v => v / 255)
      .map(c => c <= .04045 ? c / 12.92 : ((c + .055) / 1.055) ** 2.4);
    return .2126*r + .7152*g + .0722*b;
  }
  function background(el) {
    const color = getComputedStyle(el).backgroundColor;
    return color === "rgba(0, 0, 0, 0)" ? background(el.parentElement) : color;
  }
  const minima = {text:21, link:21, edge:21};
  function check(el, kind, a, b) {
    const x = luminance(a) + .05, y = luminance(b) + .05;
    const ratio = Math.max(x/y,y/x);
    if (ratio < {text:7,link:4.5,edge:3}[kind])
      throw Error([kind,ratio,a,b,el.outerHTML.slice(0,150)].join(" "));
    minima[kind] = Math.min(minima[kind], ratio);
  }
  for (const el of document.querySelectorAll("body *")) {
    if (!el.getClientRects().length || el.closest(".sr")) continue;
    const style = getComputedStyle(el), bg = background(el);
    if ([...el.childNodes].some(n => n.nodeType === 3 && n.textContent.trim()))
      check(el, el.closest("a,button,small") ? "link" : "text", style.color, bg);
    if (parseFloat(style.borderTopWidth)) {
      check(el, "edge", style.borderTopColor, bg);
      check(el, "edge", style.borderTopColor, background(el.parentElement));
    }
    if (el.matches(".track span,.btn,.platform")) check(el,"edge",bg,background(el.parentElement));
  }
  return minima;
}
