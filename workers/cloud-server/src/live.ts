export type Role = "viewer"|"commenter"|"editor"|"owner";
type Grant = {role: Exclude<Role,"owner">, expires:number};
export type Identity = {sub?:string,link?:string,expires?:number,digest?:string};
/** Who may do what. `rev` counts the changes to it. */
export type Meta = {owner:string, grants:Record<string,Grant>, links:Record<string,{expires:number,pass?:string}>, stopped?:boolean, rev?:number};

/** For viewers and commenters: what is on the page now, as JSON. Editors speak maktab.collab.v1. */
export const PROTOCOL = "maktab.live.v1";
export const SEATS = 100;
export const validateUpgrade = (headers:Headers,origin:string,protocols:string[]) => {
  const protocol = headers.get("sec-websocket-protocol")??"";
  return headers.get("origin") === origin && headers.get("upgrade")?.toLowerCase() === "websocket" &&
    protocols.includes(protocol) ? protocol : null;
};

export async function identify(value:string) {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(value));
  return Array.from(new Uint8Array(digest), b=>b.toString(16).padStart(2,"0")).join("");
}

export function authorize(meta:Meta, user:Identity, now:number):Role|null {
  if (meta.stopped || (user.expires !== undefined && user.expires <= now)) return null;
  if (user.sub && user.sub === meta.owner) return "owner";
  const grant = user.sub && Object.hasOwn(meta.grants,user.sub) && meta.grants[user.sub];
  if (grant && grant.expires > now) return grant.role;
  if (user.link && Object.hasOwn(meta.links,user.link) && meta.links[user.link].expires > now) return "viewer";
  return null;
}

export const edits = (role:Role|null) => role === "owner" || role === "editor";
/** An editor for whom there is no place watches. The owner always gets in. */
export const seat = (role:Role,occupied:number):Role => role==="editor" && occupied>=SEATS ? "viewer" : role;
