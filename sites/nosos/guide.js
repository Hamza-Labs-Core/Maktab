// Search inside one guide. The words are in search.json, next to the page.
(function () {
  "use strict";
  const form = document.querySelector(".guide-search");
  if (!form) return;
  const input = form.querySelector("input");
  const status = form.querySelector("[role=status]");
  const list = form.querySelector(".guide-results");
  const SAME = { "ٱ": "ا", "ى": "ي", "ی": "ي", "ة": "ه", "ک": "ك" };
  const LIMIT = 12;
  let data = null;

  // Letters without diacritics, tatweel, hamza seats or case. at[i] is where letter i was in the text.
  function fold(text) {
    let out = "";
    const at = [];
    let pos = 0;
    for (const char of text) {
      const plain = char.normalize("NFKD").replace(/[\p{M}\p{Cf}\u0640]/gu, "").toLowerCase();
      for (const c of plain) {
        const digit = "٠١٢٣٤٥٦٧٨٩".indexOf(c);
        const same = digit >= 0 ? String(digit) : (SAME[c] || c);
        out += same;
        for (let i = 0; i < same.length; i++) at.push(pos);
      }
      pos += char.length;
    }
    at.push(pos);
    return { out, at };
  }

  function load() {
    data = data || fetch("search.json").then((r) => {
      if (!r.ok) throw new Error(String(r.status));
      return r.json();
    }).then(async (raw) => {
      if (raw.more) {
        const rest = await fetch(raw.more);
        if (!rest.ok) throw new Error(String(rest.status));
        raw.sections.push(...await rest.json());
      }
      return raw;
    }).then((raw) => raw.sections.map(([page, heading, anchor, text]) => {
      const [title, slug] = raw.pages[page];
      return { title, slug, heading, anchor, text, inTitle: fold(title).out, inHeading: fold(heading).out, inText: fold(text) };
    })).catch(() => { data = null; return []; });
    return data;
  }

  // A word also matches without the Arabic article: الحفظ finds حفظ.
  function forms(word) {
    return /^ال.{3,}/.test(word) ? [word, word.slice(2)] : [word];
  }

  function score(section, words) {
    let total = 0;
    for (const word of words) {
      const best = Math.max(...forms(word).map((w, i) =>
        ((section.inHeading.includes(w) ? 12 : 0) + (section.inTitle.includes(w) ? 5 : 0)
          + ((" " + section.inText.out).includes(" " + w) ? 3 : section.inText.out.includes(w) ? 2 : 0)) / (i + 1)));
      if (!best) return 0;
      total += best;
    }
    return total;
  }

  function snippet(section, words) {
    const { out, at } = section.inText;
    const hits = [];
    for (const word of words) {
      const w = forms(word).find((f) => out.includes(f));
      if (w) hits.push([out.indexOf(w), w.length]);
    }
    hits.sort((a, b) => a[0] - b[0]);
    const span = document.createElement("span");
    const first = hits.length ? at[hits[0][0]] : 0;
    let start = first > 40 ? section.text.lastIndexOf(" ", first - 30) + 1 : 0;
    let end = Math.min(section.text.length, start + 130);
    if (end < section.text.length) end = Math.max(section.text.lastIndexOf(" ", end), start + 60);
    if (start) span.append("…");
    for (const [i, length] of hits) {
      const from = at[i];
      const to = at[i + length];
      if (from < start || to > end) continue;
      const mark = document.createElement("mark");
      mark.textContent = section.text.slice(from, to);
      span.append(section.text.slice(start, from), mark);
      start = to;
    }
    span.append(section.text.slice(start, end) + (end < section.text.length ? "…" : ""));
    return span;
  }

  async function search() {
    const query = input.value;
    const words = fold(query).out.split(/\s+/).filter(Boolean);
    const sections = words.length ? await load() : [];
    if (query !== input.value) return;
    const found = sections.map((s) => [score(s, words), s]).filter(([n]) => n).sort((a, b) => b[0] - a[0]);
    status.textContent = !words.length ? "" : !found.length ? form.dataset.none
      : found.length === 1 ? form.dataset.one : form.dataset.many.replace("{}", found.length);
    list.hidden = !words.length;
    list.replaceChildren(...found.slice(0, LIMIT).map(([, s]) => {
      const link = document.createElement("a");
      link.href = s.slug + window.location.search + (s.anchor ? "#" + s.anchor : "");
      const title = document.createElement("strong");
      title.textContent = s.anchor ? s.title + " › " + s.heading : s.title;
      link.append(title, snippet(s, words));
      const item = document.createElement("li");
      item.append(link);
      return item;
    }));
    if (words.length && !found.length) {
      const item = document.createElement("li");
      const none = document.createElement("p");
      none.textContent = form.dataset.none;
      item.append(none);
      list.append(item);
    }
  }

  form.addEventListener("submit", (e) => {
    e.preventDefault();
    const first = list.querySelector("a");
    if (first) first.click();
  });
  input.addEventListener("focus", load);
  input.addEventListener("input", search);
  form.addEventListener("keydown", (e) => {
    const links = [...list.querySelectorAll("a")];
    const now = links.indexOf(document.activeElement);
    if (e.key === "Escape") {
      list.hidden = true;
      input.focus();
    } else if ((e.key === "ArrowDown" || e.key === "ArrowUp") && links.length) {
      e.preventDefault();
      list.hidden = false;
      const next = now + (e.key === "ArrowDown" ? 1 : -1);
      (next < 0 ? input : links[Math.min(next, links.length - 1)]).focus();
    }
  });
  document.addEventListener("click", (e) => {
    if (!form.contains(e.target) || (e.target instanceof Element && e.target.closest("a"))) list.hidden = true;
  });
  form.hidden = false;
})();
