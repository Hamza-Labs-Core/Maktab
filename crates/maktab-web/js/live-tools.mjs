// What the tools of a shared document have in common: windows over the panel, buttons that are
// only a picture, and the short word at the bottom that something was done.
import { el, tr } from "./live-view.mjs";

export const ICONS={
  close:"M18 6 6 18 M6 6l12 12",
  history:"M3 12a9 9 0 1 0 3-6.7L3 8 M3 3v5h5 M12 7v5l3 2",
  mention:"M16 12a4 4 0 1 1-8 0 4 4 0 0 1 8 0v1.5a2.5 2.5 0 0 0 5 0V12a9 9 0 1 0-4 7.5",
  share:"M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2 M13 7a4 4 0 1 1-8 0 4 4 0 1 1 8 0 M20 8v6 M17 11h6",
  audit:"M12 3l8 3v6c0 4.5-3.4 8-8 9-4.6-1-8-4.5-8-9V6z M9 12l2 2 4-4",
  check:"M20 6 9 17l-5-5",
  warn:"M12 9v4 M12 17h.01 M10.3 3.9 2 18a2 2 0 0 0 1.7 3h16.6a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z",
  signout:"M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4 M16 17l5-5-5-5 M21 12H9",
  remove:"M4 7h16 M9 7V4h6v3 M6 7l1 13h10l1-13",
};
export function icon(path) {
  const ns="http://www.w3.org/2000/svg", svg=document.createElementNS(ns,"svg"), shape=document.createElementNS(ns,"path");
  svg.setAttribute("viewBox","0 0 24 24");
  svg.setAttribute("aria-hidden","true");
  shape.setAttribute("d",path);
  svg.append(shape);
  return svg;
}
/** While `stays` says so, the button does not take the focus from the field that has it. */
export const press=(cls,words,fn,stays)=>{
  const button=el("button",words,cls);
  button.type="button";
  // Safari gives a button no focus for a click, and closing a window hands it back to nobody.
  button.onclick=event=>{ if(!stays?.()) button.focus({preventScroll:true}); return fn(event); };
  if(stays) button.onmousedown=event=>{ if(stays()) event.preventDefault(); };
  return button;
};
/** A picture for a button. Its name is what the tooltip says, and nothing more. */
export const picture=(cls,name,path,fn,stays)=>{
  const button=press(cls,null,fn,stays);
  button.append(icon(path));
  button.title=name;
  button.setAttribute("aria-label",name);
  return button;
};
export const field=(name,type="text")=>{
  const box=el("input",null,"text-input");
  box.type=type;
  box.placeholder=name;
  box.setAttribute("aria-label",name);
  return box;
};
export const pick=(name,options,value)=>{
  const box=el("select",null,"role-select");
  box.setAttribute("aria-label",name);
  for(const [key,words] of options) box.append(new Option(words,key,false,key===value));
  return box;
};
export const when=time=>new Date(time).toLocaleString(document.documentElement.lang,{dateStyle:"medium",timeStyle:"short"});
export const roleName=role=>tr(...{owner:["Owner","المالك"],editor:["Editor","محرّر"],commenter:["Commenter","معلّق"],viewer:["Viewer","مشاهد"]}[role]);
/** The first two characters of a name, as Juice draws a person without a picture. */
export const avatar=name=>{ const mark=el("span",name.slice(0,2).toUpperCase(),"avatar"); mark.setAttribute("aria-hidden","true"); return mark; };

/** A window over the panel. It takes the focus, gives it back, and Escape closes it alone. */
export function windowOf(panel,cls,name,...extra) {
  const box=el("dialog",null,"juice "+cls), head=el("div",null,"juice-head"), title=el("h3",name,"juice-title"), body=el("div",null,"juice-body");
  title.id="juice-"+crypto.randomUUID();
  box.setAttribute("aria-labelledby",title.id);
  head.append(title,...extra,picture("juice-icon",tr("Close","إغلاق"),ICONS.close,()=>box.close()));
  box.append(head,body);
  // What happens in here is not for the document under it.
  box.addEventListener("cancel",event=>event.stopPropagation());
  box.addEventListener("close",()=>box.remove());
  box.addEventListener("click",event=>{ if(event.target===box && !box.classList.contains("drawer")) box.close(); });
  panel.append(box);
  box.showModal();
  return {box,head,title,body,close:()=>box.close(),get open(){ return box.isConnected; }};
}
/** `undo`, if there is one, is the way back for as long as the words are there. They stay if it gives
    `false`, because nothing can be written at that moment. Gives the words, for
    whoever has to take them away before that. */
export function toast(panel,words,undo) {
  panel.querySelector(":scope .juice-toast")?.remove();
  const note=el("div",null,"juice juice-toast"), said=el("span",words);
  said.setAttribute("role","status");
  note.append(said);
  if(undo) note.append(press("juice-undo",tr("Undo","تراجع"),()=>{ if(undo()!==false) note.remove(); }));
  // Over whatever window is open: one that is modal hides all that is not in it.
  ([...panel.querySelectorAll("dialog[open]")].at(-1)??panel).append(note);
  setTimeout(()=>note.remove(),undo?12000:4000);
  return note;
}
