// Signing in to a regional server and out again, with every step real but the issuer, which is
// login-issuer.ts. crates/maktab-server/tests/image/login.sh starts both. No session is made here.
import test, { after, before } from "node:test";
import { strict as assert } from "node:assert";
import { execFileSync } from "node:child_process";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import type { IncomingHttpHeaders } from "node:http";
import { request } from "node:https";
import { connect, type Socket } from "node:net";
import { join } from "node:path";
import { createServer } from "node:tls";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import type { BrowserContext, Page } from "playwright";

const region = process.env.MAKTAB_TEST_REGION, certs = process.env.MAKTAB_TEST_CERTS;
if ((region !== "eu" && region !== "us") || !certs) throw Error("Started by crates/maktab-server/tests/image/login.sh");
const other = region === "eu" ? "us" : "eu";
const HOST = `${region}.maktab.qa.hamzalabs.dev`, ORIGIN = "https://" + HOST;
const ISSUER_HOST = "auth.qa.hamzalabs.dev", ISSUER = "https://" + ISSUER_HOST;
const LOGIN = ORIGIN + "/v1/live/login", CALLBACK = ORIGIN + "/v1/live/callback";
const SESSION_COOKIE = "__Host-maktab_session", FLOW_COOKIE = "__Host-maktab_login";
const ports: Record<string, number> = { [ISSUER_HOST]: 8443 };
const file = (name: string) => readFileSync(join(certs, name));

/** The proxy that a region has in front: TLS ends here, and nothing is changed. */
const open = new Set<Socket>();
const front = createServer({ key: file("front.key"), cert: file("front.crt") }, client => {
  const server = connect(8080, "127.0.0.1");
  for (const end of [client, server]) {
    open.add(end);
    end.on("error", () => { client.destroy(); server.destroy(); });
    end.on("close", () => open.delete(end));
  }
  // The other way round the pipe ends the client, after the last of the answer.
  client.on("close", () => server.destroy());
  client.pipe(server).pipe(client);
});
before(async () => {
  front.listen(0, "127.0.0.1");
  await once(front, "listening");
  ports[HOST] = (front.address() as { port: number }).port;
});
after(() => {
  front.close();
  for (const socket of open) socket.destroy();
});

/** In the throwaway database, as its administrator. */
const sql = (statement: string) => execFileSync("docker", ["compose", "-p", "maktab-login", "-f",
  fileURLToPath(new URL("compose.yaml", import.meta.url)), "exec", "-T", "db",
  "psql", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "maktab", "-qAtc", statement], { encoding: "utf8" }).trim();
const sessions = () => Number(sql("SELECT count(*) FROM web_sessions"));

type Answer = { status: number; headers: IncomingHttpHeaders; cookies: string[]; body: string };
/** One request that follows nothing. The certificate has to be of the test's authority and for this host. */
function wire(url: string, cookie?: string, method = "GET", headers: Record<string, string> = {}) {
  const { hostname, pathname, search } = new URL(url);
  return new Promise<Answer>((resolve, reject) => {
    const req = request({
      host: "127.0.0.1", port: ports[hostname], servername: hostname, ca: file("ca.crt"), agent: false,
      method, path: pathname + search, headers: { host: hostname, ...cookie && { cookie }, ...headers }, timeout: 30000,
    }, res => {
      let body = "";
      res.setEncoding("utf8").on("data", part => { body += part; }).on("error", reject);
      res.on("end", () => resolve({ status: res.statusCode!, headers: res.headers, cookies: res.headers["set-cookie"] ?? [], body }));
    });
    req.on("timeout", () => req.destroy(Error("No answer")));
    req.on("error", reject).end();
  });
}
/** What a browser would send back of a cookie that it was just given. */
function given(answer: Answer, name: string) {
  const set = answer.cookies.filter(cookie => cookie.startsWith(name + "="));
  assert.equal(set.length, 1, name);
  assert.match(set[0], /^[\w-]+=[\w-]{43}; Secure; HttpOnly; Path=\/; SameSite=Lax$/);
  return set[0].split(";")[0];
}
const expired = (name: string) => `${name}=; Secure; HttpOnly; Path=/; SameSite=Lax; Max-Age=0`;

/** As far as the way back from the issuer, which nobody has gone yet. */
async function begin(choice: string) {
  const start = await wire(LOGIN);
  assert.equal(start.status, 302);
  const flow = given(start, FLOW_COOKIE), to = start.headers.location!;
  assert.ok(to.startsWith(ISSUER + "/authorize?"));
  const page = await wire(to);
  assert.equal(page.status, 200, "the issuer takes what the server asks");
  const path = new RegExp(`href="([^"]+)">${choice}<`).exec(page.body)![1];
  const chosen = await wire(ISSUER + path);
  assert.equal(chosen.status, 302);
  assert.ok(chosen.headers.location!.startsWith(CALLBACK + "?"));
  return { flow, back: chosen.headers.location! };
}
/** Refused, with no session, and the sign-in that was under way is over. */
function refused(answer: Answer, status: number) {
  assert.equal(answer.status, status, answer.body);
  assert.deepEqual(answer.cookies, [expired(FLOW_COOKIE)]);
}
const account = (session?: string) => wire(ORIGIN + "/v1/live", session);

test("a sign-in belongs to the browser that began it, and works once", async () => {
  const { flow, back } = await begin("alice"), stranger = await begin("alice"), had = sessions();
  refused(await wire(back), 400);
  refused(await wire(back, stranger.flow), 400);
  assert.equal(sessions(), had);

  const signedIn = await wire(back, flow);
  assert.equal(signedIn.status, 302, signedIn.body);
  assert.equal(signedIn.headers.location, ORIGIN + "/");
  assert.equal(signedIn.headers["cache-control"], "no-store");
  assert.ok(signedIn.cookies.includes(expired(FLOW_COOKIE)));
  const session = given(signedIn, SESSION_COOKIE);
  assert.equal(sessions(), had + 1);
  const me = await account(session);
  assert.equal(me.status, 200);
  assert.equal(JSON.parse(me.body).subject, "alice");
  refused(await wire(back, flow), 400);
  assert.equal(sessions(), had + 1);

  // Another site cannot sign somebody out. The region itself can, and the handle is then worth nothing.
  const logout = ORIGIN + "/v1/live/logout", signout = ORIGIN + "/v1/live/signout";
  const name = me.headers["live-session"] as string;
  assert.match(name, /^[\w-]{43}$/);
  assert.ok(!session.includes(name));
  for (const origin of [{}, { origin: `https://${other}.maktab.qa.hamzalabs.dev` }]) {
    assert.equal((await wire(logout, session, "POST", origin)).status, 403);
    assert.equal((await wire(signout, session, "POST", { "live-session": name, ...origin })).status, 403);
  }
  // The request of the panel names one session, and ends that or none. Another sign-in of the same
  // account stays, and no answer takes a cookie from the browser.
  const later = await begin("alice"), newer = given(await wire(later.back, later.flow), SESSION_COOKIE);
  const newest = (await account(newer)).headers["live-session"] as string;
  assert.notEqual(newest, name);
  const ends = (cookie: string | undefined, named: Record<string, string>) => wire(signout, cookie, "POST", { origin: ORIGIN, ...named });
  for (const [cookie, named, status] of [[session, {}, 400], [undefined, { "live-session": name }, 401], [newer, { "live-session": name }, 412]] as const) {
    const answer = await ends(cookie, named);
    assert.deepEqual([answer.status, answer.cookies], [status, []]);
  }
  assert.deepEqual([(await account(session)).status, (await account(newer)).status], [200, 200]);
  const gone = await ends(newer, { "live-session": newest });
  assert.deepEqual([gone.status, gone.cookies], [204, []]);
  assert.equal((await account(newer)).status, 401);
  assert.equal((await account(session)).status, 200);
  const signedOut = await wire(logout, session, "POST", { origin: ORIGIN });
  assert.equal(signedOut.status, 204);
  assert.deepEqual(signedOut.cookies, [expired(SESSION_COOKIE)]);
  assert.equal((await account(session)).status, 401);
  assert.equal((await account()).status, 401);
});

test("only the issuer, the region and its own people get a session", async () => {
  const had = sessions();
  const foreign = await begin("alice"), named = new URL(foreign.back);
  named.searchParams.set("iss", "https://auth.hamzalabs.dev");
  refused(await wire(named.href, foreign.flow), 403);
  // Signed by the right issuer, for the right person, and made for the client of the other region.
  const elsewhere = await begin("alice-elsewhere");
  refused(await wire(elsewhere.back, elsewhere.flow), 403);
  const unknown = await begin("mallory");
  refused(await wire(unknown.back, unknown.flow), 403);
  assert.equal(sessions(), had);
});

test("an organization of another region cannot sign in here", async () => {
  const { flow, back } = await begin("alice"), had = sessions();
  const move = (to: string) => sql(`UPDATE org_identity_bindings SET region='${to}'`);
  move(other);
  try {
    const start = await wire(LOGIN);
    assert.equal(start.status, 403);
    assert.equal(start.headers.location, undefined);
    assert.deepEqual(start.cookies, []);
    // Nor can somebody who was on the way when it moved.
    refused(await wire(back, flow), 403);
    assert.equal(sessions(), had);
  } finally {
    move(region);
  }
});

const SAVED = ["Saved", "تم الحفظ"];
const saved = (page: Page) => page.waitForFunction(words => words.includes(document.querySelector("dialog output")?.textContent!), SAVED);
const fields = (page: Page) => page.locator(".live-text > .live-words > textarea");
async function shows(page: Page, want: string[]) {
  let seen: string[] = [];
  for (let i = 0; i < 200; i++) {
    seen = await fields(page).evaluateAll(areas => areas.map(area => (area as HTMLTextAreaElement).value));
    if (JSON.stringify(seen) === JSON.stringify(want)) return;
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  assert.deepEqual(seen, want);
}
const status = (page: Page, path: string) => page.evaluate(async path => (await fetch(path)).status, path);

test("chromium: people sign in from the editor, write together, lose their membership and sign out", async t => {
  // Any other name does not exist for this browser.
  const rules = [HOST, ISSUER_HOST].map(name => `MAP ${name}:443 127.0.0.1:${ports[name]}`);
  const browser = await chromium.launch({ args: [`--host-resolver-rules=${[...rules, "MAP * ~NOTFOUND"].join(",")}`] });
  t.after(() => browser.close());
  const wrong: string[] = [];
  const person = async () => {
    const context = await browser.newContext({ locale: "en-US", viewport: { width: 1280, height: 800 }, ignoreHTTPSErrors: true });
    context.setDefaultTimeout(30000);
    context.on("weberror", error => wrong.push(error.error().message));
    context.on("request", req => {
      // Without the query, which may have a code in it.
      const { protocol, origin, pathname } = new URL(req.url());
      if (/^(https?|wss?):$/.test(protocol) && ![ORIGIN, ISSUER].includes(origin)) wrong.push("another origin: " + origin + pathname);
    });
    return context;
  };
  const visit = async (context: BrowserContext, path = "/") => {
    const page = await context.newPage();
    await page.goto(ORIGIN + path);
    await page.locator("#main-workspace").waitFor();
    return page;
  };
  const panel = async (page: Page) => {
    await page.locator("#liveShare").click();
    await page.locator("dialog.live-panel[open]").waitFor();
  };
  const session = async (context: BrowserContext) => (await context.cookies(ORIGIN)).find(cookie => cookie.name === SESSION_COOKIE);
  /** From the panel, over the issuer's page, to the editor in the tab that this opened. */
  const signIn = async (context: BrowserContext, name: string) => {
    const page = await visit(context);
    assert.equal(await status(page, "/v1/live"), 401);
    // One of a session that has ended may still be there.
    const before = await session(context);
    await panel(page);
    const [tab] = await Promise.all([context.waitForEvent("page"), page.getByRole("link", { name: "Sign in", exact: true }).click()]);
    await tab.getByRole("link", { name, exact: true }).click();
    await tab.locator("#main-workspace").waitFor();
    assert.equal(tab.url(), ORIGIN + "/");
    const cookie = await session(context);
    assert.ok(cookie);
    assert.notEqual(cookie.value, before?.value);
    assert.deepEqual([cookie.domain, cookie.path, cookie.secure, cookie.httpOnly, cookie.sameSite], [HOST, "/", true, true, "Lax"]);
    assert.ok(!(await context.cookies(ORIGIN)).some(left => left.name === FLOW_COOKIE));
    assert.equal(await tab.evaluate(() => document.cookie), "");
    assert.equal(await tab.evaluate(async () => (await (await fetch("/v1/live")).json()).subject), name);
    await page.close();
    return tab;
  };
  const upload = { name: "canary.txt", mimeType: "text/plain", buffer: Buffer.from("canary one\ncanary two") };

  const aliceBrowser = await person(), alice = await signIn(aliceBrowser, "alice");
  await panel(alice);
  // From here on the panel knows whom a document is for.
  await alice.getByText(/Only visible content is uploaded\.$/).waitFor();
  await alice.locator('dialog input[type="file"]').setInputFiles(upload);
  await saved(alice);
  await shows(alice, ["canary one", "canary two"]);
  const id = /#live\/(.*)/.exec(alice.url())![1];
  const invited = await alice.evaluate(async id => (await fetch(`/v1/live/${id}/invite`, {
    method: "POST", headers: { "content-type": "application/json" },
    body: JSON.stringify({ subject: "bob", role: "editor", expires: Date.now() + 3600000 }),
  })).status, id);
  assert.equal(invited, 200);

  const bobBrowser = await person();
  await (await signIn(bobBrowser, "bob")).close();
  const bob = await visit(bobBrowser, "/#live/" + id);
  await saved(bob);
  await fields(bob).first().fill("canary from bob");
  await shows(alice, ["canary from bob", "canary two"]);
  await Promise.all([saved(alice), saved(bob)]);
  await bob.close();

  // Out of the organization: the session that is still there, the document and a new sign-in.
  const removed = await visit(bobBrowser);
  assert.equal(await status(removed, `/v1/live/${id}/people`), 200);
  sql("UPDATE org_members SET status='removed' WHERE actor_id=(SELECT id FROM identities WHERE sub='bob')");
  assert.equal(await status(removed, "/v1/live"), 401);
  assert.equal(await status(removed, `/v1/live/${id}/people`), 403);
  const had = sessions();
  await removed.goto(LOGIN);
  const [denied] = await Promise.all([
    removed.waitForResponse(res => res.url().startsWith(CALLBACK + "?")),
    removed.getByRole("link", { name: "bob", exact: true }).click(),
  ]);
  assert.equal(denied.status(), 403);
  assert.equal(sessions(), had);
  assert.equal(await status(alice, "/v1/live"), 200, "nobody else is out");

  // Signing out ends the session. Its handle stays in the browser and is worth nothing, there or
  // elsewhere: when the answer arrives, a newer one could be in its place.
  const kept = (await session(aliceBrowser))!;
  const beside = await visit(aliceBrowser, "/#live/" + id);
  await saved(beside);
  const signOut = alice.getByRole("button", { name: "Sign out", exact: true });
  await signOut.click();
  await alice.getByText("A shared document is open in another tab.").waitFor();
  assert.equal(await status(alice, "/v1/live"), 200);
  await beside.close();
  await alice.waitForFunction(async () => (await navigator.locks.query()).held!.filter(({ name }) => name === "live-room").length === 1);
  const [ended] = await Promise.all([alice.waitForResponse(ORIGIN + "/v1/live/signout"), signOut.click()]);
  assert.equal(ended.status(), 204);
  await alice.getByText("You are signed out of Maktab in this browser. You may still be signed in with your identity provider.").waitFor();
  assert.equal(new URL(alice.url()).hash, "");
  assert.equal(await fields(alice).count(), 0);
  assert.equal((await session(aliceBrowser))!.value, kept.value);
  await alice.close();
  assert.equal((await account(`${SESSION_COOKIE}=${kept.value}`)).status, 401);
  const out = await visit(aliceBrowser);
  assert.equal(await status(out, "/v1/live"), 401);
  assert.equal(await status(out, `/v1/live/${id}/people`), 403);
  await panel(out);
  await out.locator('dialog input[type="file"]').setInputFiles(upload);
  await out.getByText("Sign in, then try again.").waitFor();
  await out.getByRole("link", { name: "Sign in", exact: true }).waitFor();
  await out.close();

  // It ended no sharing: after another sign-in the document is there, as it was left.
  await (await signIn(aliceBrowser, "alice")).close();
  const again = await visit(aliceBrowser, "/#live/" + id);
  await saved(again);
  await shows(again, ["canary from bob", "canary two"]);
  assert.deepEqual(wrong, []);
});
