// A synthetic stand-in for the QA issuer, in a container of its own on the network of
// crates/maktab-server/tests/image/login.sh. It has the issuer's name only there, a certificate of
// that test's own authority, and a signing key that it makes at its start and never writes down.
// Whoever opens its page chooses who to be. It is strict about everything the server sends.
import { createHash, generateKeyPairSync, randomBytes, sign } from "node:crypto";
import { readFileSync } from "node:fs";
import { createServer } from "node:https";
import type { IncomingMessage, ServerResponse } from "node:http";

const ISSUER = "https://auth.qa.hamzalabs.dev";
const setting = (name: string) => {
  const value = process.env[name];
  if (!value) throw Error("Set " + name);
  return value;
};
const CLIENT = setting("ISSUER_CLIENT"), OTHER_CLIENT = setting("ISSUER_OTHER_CLIENT");
const SECRET = setting("ISSUER_SECRET"), REDIRECT = setting("ISSUER_REDIRECT");

type Asked = { state: string; nonce: string; challenge: string };
/** Who can be chosen, and for which client the token is then made. */
const CHOICES: Record<string, { sub: string; aud: string }> = {
  alice: { sub: "alice", aud: CLIENT },
  bob: { sub: "bob", aud: CLIENT },
  // Known to the issuer, and to nobody in the region.
  mallory: { sub: "mallory", aud: CLIENT },
  "alice-elsewhere": { sub: "alice", aud: OTHER_CLIENT },
};
const asked = new Map<string, Asked>(), codes = new Map<string, Asked & { sub: string; aud: string }>();

const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "P-256" });
const KID = randomBytes(8).toString("hex");
const random = () => randomBytes(32).toString("base64url");
const sha256 = (value: string) => createHash("sha256").update(value).digest();
const half = (value: string) => sha256(value).subarray(0, 16).toString("base64url");
function jwt(claims: object) {
  const part = (value: object) => Buffer.from(JSON.stringify(value)).toString("base64url");
  const input = part({ alg: "ES256", typ: "JWT", kid: KID }) + "." + part(claims);
  return input + "." + sign("sha256", Buffer.from(input), { key: privateKey, dsaEncoding: "ieee-p1363" }).toString("base64url");
}

function answer(res: ServerResponse, status: number, type: string, body: string, more: Record<string, string> = {}) {
  res.writeHead(status, { "content-type": type, "content-length": Buffer.byteLength(body), "cache-control": "no-store", ...more });
  res.end(body);
}
const json = (res: ServerResponse, status: number, body: object) => answer(res, status, "application/json", JSON.stringify(body));

/** Exactly these parameters, each of them once. */
function exactly(given: URLSearchParams, names: string[]) {
  const keys = [...given.keys()];
  return keys.length === names.length && names.every(name => keys.includes(name));
}

function authorize(query: URLSearchParams, res: ServerResponse) {
  const value = (name: string) => query.get(name) ?? "";
  const ok = exactly(query, ["client_id", "state", "nonce", "redirect_uri", "scope", "response_type", "code_challenge", "code_challenge_method", "max_age"])
    && value("client_id") === CLIENT && value("redirect_uri") === REDIRECT && value("scope") === "openid"
    && value("response_type") === "code" && value("code_challenge_method") === "S256" && value("max_age") === "3600"
    && ["state", "nonce", "code_challenge"].every(name => /^[\w-]{43}$/.test(value(name)));
  if (!ok) return answer(res, 400, "text/plain", "invalid request");
  const id = randomBytes(16).toString("hex");
  asked.set(id, { state: value("state"), nonce: value("nonce"), challenge: value("code_challenge") });
  const links = Object.keys(CHOICES).map(name => `<li><a href="/choose/${id}/${name}">${name}</a></li>`).join("");
  answer(res, 200, "text/html; charset=utf-8", `<!doctype html><html lang="en"><title>Test issuer</title><ul>${links}</ul></html>`);
}

function choose(path: string, res: ServerResponse) {
  const [, , id, name] = path.split("/");
  const request = asked.get(id), who = Object.hasOwn(CHOICES, name ?? "") ? CHOICES[name] : undefined;
  if (!request || !who) return answer(res, 400, "text/plain", "invalid choice");
  asked.delete(id);
  const code = random();
  codes.set(code, { ...request, ...who });
  const query = new URLSearchParams({ code, state: request.state, iss: ISSUER });
  answer(res, 302, "text/plain", "", { location: REDIRECT + "?" + query });
}

async function token(req: IncomingMessage, res: ServerResponse) {
  let body = "";
  for await (const chunk of req) {
    body += chunk;
    if (body.length > 8192) return json(res, 400, { error: "invalid_request" });
  }
  const form = new URLSearchParams(body), value = (name: string) => form.get(name) ?? "";
  if (req.headers["content-type"] !== "application/x-www-form-urlencoded"
    || !exactly(form, ["client_id", "client_secret", "code", "code_verifier", "redirect_uri", "grant_type"])
    || value("grant_type") !== "authorization_code") return json(res, 400, { error: "invalid_request" });
  if (value("client_id") !== CLIENT || value("client_secret") !== SECRET) return json(res, 401, { error: "invalid_client" });
  const code = value("code"), grant = codes.get(code);
  // A code is good for one attempt.
  codes.delete(code);
  if (!grant || value("redirect_uri") !== REDIRECT || sha256(value("code_verifier")).toString("base64url") !== grant.challenge) {
    return json(res, 400, { error: "invalid_grant" });
  }
  const now = Math.floor(Date.now() / 1000), access = random();
  json(res, 200, {
    token_type: "Bearer", expires_in: 300, access_token: access,
    id_token: jwt({
      iss: ISSUER, sub: grant.sub, aud: grant.aud, iat: now, exp: now + 300, auth_time: now, nonce: grant.nonce,
      amr: ["pwd"], sid: random(), at_hash: half(access), c_hash: half(code),
    }),
  });
}

const server = createServer({ key: readFileSync("/tls/issuer.key"), cert: readFileSync("/tls/issuer.crt") }, (req, res) => {
  const url = new URL(req.url ?? "/", ISSUER);
  if (req.headers.host !== new URL(ISSUER).host) return answer(res, 421, "text/plain", "another host");
  if (req.method === "POST" && url.pathname === "/token") {
    token(req, res).catch(() => res.destroy());
    return;
  }
  if (req.method !== "GET") return answer(res, 405, "text/plain", "");
  if (url.pathname === "/.well-known/openid-configuration") return json(res, 200, {
    issuer: ISSUER, authorization_endpoint: ISSUER + "/authorize", token_endpoint: ISSUER + "/token",
    jwks_uri: ISSUER + "/.well-known/jwks.json", response_types_supported: ["code"],
    id_token_signing_alg_values_supported: ["ES256"], code_challenge_methods_supported: ["S256"],
    authorization_response_iss_parameter_supported: true,
  });
  if (url.pathname === "/.well-known/jwks.json") {
    return json(res, 200, { keys: [{ ...publicKey.export({ format: "jwk" }), kid: KID, use: "sig", alg: "ES256" }] });
  }
  if (url.pathname === "/authorize") return authorize(url.searchParams, res);
  if (url.pathname.startsWith("/choose/")) return choose(url.pathname, res);
  answer(res, 404, "text/plain", "");
});
server.listen(443);
process.on("SIGTERM", () => process.exit(0));
