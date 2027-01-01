// The people and their sessions in the throwaway database of
// crates/maktab-server/tests/image/editor.sh, as SQL. Nobody signs in there: the provider of
// the real environments is never asked.
import { createHmac } from "node:crypto";
import { fileURLToPath } from "node:url";
import { resolve } from "node:path";

const TENANT = "10000000-0000-0000-0000-000000000001", WORKSPACE = "10000000-0000-0000-0000-000000000002";
export const region = process.env.MAKTAB_TEST_REGION ?? "eu";
if (region !== "eu" && region !== "us") throw Error("Expected an EU or US test region");
export const PEOPLE = { alice: 11, bob: 12 } as const;
export type Name = keyof typeof PEOPLE;
const handle = (name: Name) => Buffer.alloc(32, PEOPLE[name]);
/** What a browser that has signed in holds. */
export const session = (name: Name) => handle(name).toString("base64url");

/** `RegionalKey` in crates/maktab-crypto/src/secret.rs, for this region's session handles. */
function sessionMac(root: Buffer, value: Buffer) {
  const part = (data: Buffer | string) => {
    const bytes = Buffer.from(data as string), length = Buffer.alloc(8);
    length.writeBigUInt64BE(BigInt(bytes.length));
    return Buffer.concat([length, bytes]);
  };
  const label = "maktab.auth.handle_mac.v1";
  const key = createHmac("sha256", root).update("maktab.auth.kdf.v1").update(part(region)).update(part(label)).digest();
  return createHmac("sha256", key).update(part(label)).update(part(region)).update(part(value)).digest("hex");
}

const id = (n: number) => "20000000-0000-0000-0000-" + String(n).padStart(12, "0");
function sql(root: Buffer) {
  const people = (Object.keys(PEOPLE) as Name[]).map(name => {
    const actor = id(PEOPLE[name]), mac = `'\\x${sessionMac(root, handle(name))}'`;
    return `INSERT INTO identities(id,iss,sub) VALUES ('${actor}','https://auth.qa.hamzalabs.dev','${name}');
INSERT INTO org_members(tenant_id,actor_id,role,status) VALUES ('${TENANT}','${actor}','member','active');
INSERT INTO workspace_members(tenant_id,workspace_id,principal_id,kind) VALUES ('${TENANT}','${WORKSPACE}','${actor}','member');
INSERT INTO web_sessions(handle_mac,session_id,tenant_id,actor_id,issuer,sid_mac,csrf_mac,assurance,auth_time,binding_ver,idle_until,absolute_until)
 VALUES (${mac},'${id(100 + PEOPLE[name])}','${TENANT}','${actor}','https://auth.qa.hamzalabs.dev',${mac},${mac},2,now(),1,now()+interval '30 minutes',now()+interval '1 hour');`;
  });
  return `BEGIN;
UPDATE sharing_settings SET enabled=true;
INSERT INTO organizations(tenant_id) VALUES ('${TENANT}');
INSERT INTO workspaces(tenant_id,workspace_id,home_region,quota_bytes) VALUES ('${TENANT}','${WORKSPACE}','${region}',1000000000);
INSERT INTO org_identity_bindings(tenant_id,org_handle,region,environment,identity_mode,enabled) VALUES ('${TENANT}','editor','${region}','qa','default_hamza_sso',true);
INSERT INTO drive_items(tenant_id,workspace_id,item_id,kind,name,owner_id,encryption_mode) VALUES ('${TENANT}','${WORKSPACE}','${id(1)}','folder','Root','${id(PEOPLE.alice)}','standard');
INSERT INTO item_ancestors(tenant_id,workspace_id,ancestor_id,descendant_id,depth) VALUES ('${TENANT}','${WORKSPACE}','${id(1)}','${id(1)}',0);
${people.join("\n")}
COMMIT;
`;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const root = Buffer.from(process.env.MAKTAB_SESSION_KEY ?? "", "base64");
  if (root.length !== 32) throw Error("Set MAKTAB_SESSION_KEY");
  process.stdout.write(sql(root));
}
