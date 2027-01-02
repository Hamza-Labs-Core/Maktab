export type Role = "viewer"|"commenter"|"editor"|"owner";
/** `link` is the share link that gives it, for one that does not come from the owner directly. */
export type Grant = {role: Exclude<Role,"owner">, expires:number, link?:string};
export type Identity = {sub?:string,link?:string,expires?:number,digest?:string};
/** Who may do what. `grants` is whom the owner has invited, `joined` whom a link has let in, with
    the hash of each such link: what one of the two gives does not change the other. `rev` counts
    the changes to it. `history` lets readers see earlier versions. */
export type Meta = {owner:string, grants:Record<string,Omit<Grant,"link">>, joined?:Record<string,string[]>,
  links:Record<string,{expires:number,pass?:string,role?:Grant["role"]}>,
  stopped?:boolean, rev?:number, history?:boolean};

/** For viewers and commenters: what is on the page now, as JSON. Editors speak maktab.collab.v1. */
export const PROTOCOL = "maktab.live.v1";
export const SEATS = 100;
export const validateUpgrade = (headers:Headers,origin:string,protocols:string[]) => {
  const protocol = headers.get("sec-websocket-protocol")??"";
  return headers.get("origin") === origin && headers.get("upgrade")?.toLowerCase() === "websocket" &&
    protocols.includes(protocol) ? protocol : null;
};

/** Names a session, in an answer and in the request that ends it. Nobody gets in with it: it is
    made from the digest that the database keeps, and neither that nor the cookie can be had from it. */
export const SESSION="live-session";
export const nameOf=(digest:string)=>identify("maktab.live.signout.v1\n"+digest);

export async function identify(value:string) {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(value));
  return Array.from(new Uint8Array(digest), b=>b.toString(16).padStart(2,"0")).join("");
}

/** The organization that an account belongs to. Accounts of Maktab itself have none. */
export const tenantOf = (sub?:string) => /^o\.([0-9a-f]{32})\./.exec(sub??"")?.[1]??null;

export const GIVEN = ["viewer","commenter","editor"];
const own = <T>(map:Record<string,T>|undefined,key:string):T|undefined => map && Object.hasOwn(map,key)?map[key]:undefined;
/** The highest of what somebody was given and what has not ended. `role_of` of schema.sql. */
export function granted(meta:Meta, sub:string, now:number):Grant|null {
  const direct = own(meta.grants,sub), found:Grant[] = direct?[direct]:[];
  for (const link of own(meta.joined,sub)??[]) {
    const {role="viewer",expires=0} = own(meta.links,link)??{};
    found.push({role,expires,link});
  }
  const rank = ({role}:Grant) => GIVEN.indexOf(role);
  return found.filter(g=>g.expires>now).sort((a,b)=>rank(b)-rank(a) || b.expires-a.expires)[0]??null;
}
/** Everybody but the owner who was given something, whether it still counts or not. */
export const members = (meta:Meta) => [...new Set([...Object.keys(meta.grants),...Object.keys(meta.joined??{})])];

export function authorize(meta:Meta, user:Identity, now:number):Role|null {
  if (meta.stopped || (user.expires !== undefined && user.expires <= now)) return null;
  if (user.sub && user.sub === meta.owner) return "owner";
  // Whatever a policy says, an organization shares only among its own accounts. A link without
  // an account is nobody of whom that can be known.
  const tenant = tenantOf(meta.owner), grant = user.sub && tenantOf(user.sub) === tenant && granted(meta,user.sub,now);
  if (grant) return grant.role;
  if (!tenant && user.link && (own(meta.links,user.link)?.expires??0) > now) return "viewer";
  return null;
}

export const edits = (role:Role|null) => role === "owner" || role === "editor";
/** An editor for whom there is no place watches. The owner always gets in. */
export const seat = (role:Role,occupied:number):Role => role==="editor" && occupied>=SEATS ? "viewer" : role;
