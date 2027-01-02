// Signing in to a regional server and out again, with every step real but the issuer, which is
// login-issuer.ts. crates/maktab-server/tests/image/login.sh starts both. No session is made here.
import nodeTest, { after, before, type TestContext } from "node:test";
import { strict as assert } from "node:assert";
import { execFileSync, spawnSync } from "node:child_process";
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

/** What the tests were given or saw on the way: cookies, codes and what goes with them. None of
    it may be in an output of the server, and none of it is printed here. */
const secrets = new Set<string>();
const secret = (value: string | null | undefined) => { if (value) secrets.add(value); };
function secretsOf(address: string) {
  const { searchParams } = new URL(address, ORIGIN);
  for (const name of ["code", "state", "nonce", "code_challenge"]) secret(searchParams.get(name));
}
/** An error that is safe to print. Assertions compare cookies, addresses and bodies, and a browser
    says where it was going, so only words written in this file, the kind of error and the place
    are kept. */
function safe(error: unknown) {
  const { name = "Error", message = "", stack = "", generatedMessage } = error as Error & { generatedMessage?: boolean };
  const ours = name === "AssertionError" && generatedMessage === false;
  const words = ours ? message : name === "AssertionError" ? "an assertion failed" : `${/^[\w.]{1,40}$/.test(name) ? name : "Error"}, details withheld`;
  const places = stack.split("\n").flatMap(line => /^\s+at .*\blogin\.ts:(\d+:\d+)\)?$/.exec(line)?.[1] ?? []);
  const clean = new Error(words);
  clean.stack = [words, ...places.map(place => "    at login.ts:" + place)].join("\n");
  return clean;
}
const test = (name: string, fn: (t: TestContext) => Promise<void>) => nodeTest(name, async t => {
  try { await fn(t); } catch (error) { throw safe(error); }
});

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
  "psql", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "maktab", "-qAtc", statement], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim();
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
      if (res.headers.location) secretsOf(res.headers.location);
      for (const cookie of res.headers["set-cookie"] ?? []) secret(cookie.split(";")[0].split("=")[1]);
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
  assert.ok(/^[\w-]+=[\w-]{43}; Secure; HttpOnly; Path=\/; SameSite=Lax$/.test(set[0]), name + " has another form");
  return set[0].split(";")[0];
}
const expired = (name: string) => `${name}=; Secure; HttpOnly; Path=/; SameSite=Lax; Max-Age=0`;

/** As far as the way back from the issuer, which nobody has gone yet. */
async function begin(choice: string) {
  const start = await wire(LOGIN);
  assert.equal(start.status, 302, `the sign-in began with ${start.status}`);
  const flow = given(start, FLOW_COOKIE), to = start.headers.location!;
  assert.ok(to.startsWith(ISSUER + "/authorize?"), "the server sends people to another address than the issuer's");
  const page = await wire(to);
  assert.equal(page.status, 200, "the issuer takes what the server asks");
  const path = new RegExp(`href="([^"]+)">${choice}<`).exec(page.body)?.[1];
  assert.ok(path, "the issuer's page has no such choice");
  const chosen = await wire(ISSUER + path);
  assert.equal(chosen.status, 302, `the issuer answered the choice with ${chosen.status}`);
  assert.ok(chosen.headers.location!.startsWith(CALLBACK + "?"), "the issuer sends people to another address than the server's");
  return { flow, back: chosen.headers.location! };
}
/** Refused, with no session, and the sign-in that was under way is over. */
function refused(answer: Answer, status: number) {
  assert.equal(answer.status, status, `expected a refusal with ${status} and got ${answer.status}`);
  assert.deepEqual(answer.cookies, [expired(FLOW_COOKIE)], "a refusal has to end the sign-in, and to set no other cookie");
}
const account = (session?: string) => wire(ORIGIN + "/v1/live", session);

test("a sign-in belongs to the browser that began it, and works once", async () => {
  const { flow, back } = await begin("alice"), stranger = await begin("alice"), had = sessions();
  refused(await wire(back), 400);
  refused(await wire(back, stranger.flow), 400);
  assert.equal(sessions(), had);

  const signedIn = await wire(back, flow);
  assert.equal(signedIn.status, 302, `the way back ended with ${signedIn.status}`);
  assert.equal(signedIn.headers.location, ORIGIN + "/", "the way back leads to another address than the editor's");
  assert.equal(signedIn.headers["cache-control"], "no-store");
  assert.ok(signedIn.cookies.includes(expired(FLOW_COOKIE)), "the finished sign-in kept its cookie");
  const session = given(signedIn, SESSION_COOKIE);
  assert.equal(sessions(), had + 1);
  const me = await account(session);
  assert.equal(me.status, 200);
  assert.equal(JSON.parse(me.body).subject, "alice", "the session is somebody else's");
  refused(await wire(back, flow), 400);
  assert.equal(sessions(), had + 1);

  // Another site cannot sign somebody out. The region itself can, and the handle is then worth nothing.
  const logout = ORIGIN + "/v1/live/logout";
  for (const origin of [{}, { origin: `https://${other}.maktab.qa.hamzalabs.dev` }]) {
    assert.equal((await wire(logout, session, "POST", origin)).status, 403);
  }
  assert.equal((await account(session)).status, 200);
  const signedOut = await wire(logout, session, "POST", { origin: ORIGIN });
  assert.equal(signedOut.status, 204);
  assert.deepEqual(signedOut.cookies, [expired(SESSION_COOKIE)], "signing out has to end the session's cookie, and nothing else");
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
    assert.equal(start.headers.location, undefined, "a refused sign-in led somewhere");
    assert.deepEqual(start.cookies, [], "a refused sign-in set a cookie");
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
    context.on("weberror", () => wrong.push("an error in a page"));
    context.on("request", req => {
      // Without the query, which may have a code in it.
      const { protocol, origin, pathname } = new URL(req.url());
      if ([ORIGIN, ISSUER].includes(origin)) secretsOf(req.url());
      if (/^(https?|wss?):$/.test(protocol) && ![ORIGIN, ISSUER].includes(origin)) wrong.push("a request to another origin");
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
  const session = async (context: BrowserContext) => {
    const cookies = await context.cookies(ORIGIN);
    for (const { value } of cookies) secret(value);
    return cookies.find(cookie => cookie.name === SESSION_COOKIE);
  };
  /** From the panel, over the issuer's page, to the editor in the tab that this opened. */
  const signIn = async (context: BrowserContext, name: string) => {
    const page = await visit(context);
    assert.equal(await status(page, "/v1/live"), 401);
    assert.equal(await session(context), undefined, "there is a session before the sign-in");
    await panel(page);
    const [tab] = await Promise.all([context.waitForEvent("page"), page.getByRole("link", { name: "Sign in", exact: true }).click()]);
    await tab.getByRole("link", { name, exact: true }).click();
    await tab.locator("#main-workspace").waitFor();
    assert.equal(tab.url(), ORIGIN + "/", "the sign-in ended at another address than the editor's");
    const cookie = await session(context);
    assert.ok(cookie, "the sign-in left no session");
    assert.deepEqual([cookie.domain, cookie.path, cookie.secure, cookie.httpOnly, cookie.sameSite], [HOST, "/", true, true, "Lax"],
      "the session's cookie has other limits");
    assert.ok(!(await context.cookies(ORIGIN)).some(left => left.name === FLOW_COOKIE), "the finished sign-in kept its cookie");
    assert.equal(await tab.evaluate(() => document.cookie), "", "a page can read a cookie");
    assert.equal(await tab.evaluate(async () => (await (await fetch("/v1/live")).json()).subject), name, "the session is somebody else's");
    await page.close();
    return tab;
  };
  const upload = { name: "canary.txt", mimeType: "text/plain", buffer: Buffer.from("canary one\ncanary two") };

  const aliceBrowser = await person(), alice = await signIn(aliceBrowser, "alice");
  await panel(alice);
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

  // Signing out takes the handle from the browser, and a copy of it is worth nothing.
  const kept = (await session(aliceBrowser))!;
  const beside = await visit(aliceBrowser, "/#live/" + id);
  await saved(beside);
  const signOut = alice.getByRole("button", { name: "Sign out", exact: true });
  await signOut.click();
  await alice.getByText("A shared document is open in another tab.").waitFor();
  assert.equal(await status(alice, "/v1/live"), 200);
  await beside.close();
  await alice.waitForFunction(async () => (await navigator.locks.query()).held!.filter(({ name }) => name === "live-room").length === 1);
  const [ended] = await Promise.all([alice.waitForResponse(ORIGIN + "/v1/live/logout"), signOut.click()]);
  assert.equal(ended.status(), 204);
  await alice.getByText("You are signed out of Maktab in this browser. You may still be signed in with your identity provider.").waitFor();
  assert.equal(new URL(alice.url()).hash, "", "the address still names the document");
  assert.equal(await fields(alice).count(), 0);
  assert.equal(await session(aliceBrowser), undefined, "the browser still has the session's cookie");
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
  assert.equal(wrong.length, 0, `went wrong in the browser: ${wrong.join(", ")}`);
});

/** How often the tests above sign in, come back and sign out, by what the server answers. */
const OUTCOMES: Record<string, number> = {
  "live.oidc.login 302": 10, "live.oidc.login 403": 1,
  "live.oidc.callback 302": 4, "live.oidc.callback 400": 3, "live.oidc.callback 403": 5,
  "live.oidc.logout 204": 2, "live.oidc.logout 403": 2,
};

test("the server's logs say that people came and went, and nothing about them", async () => {
  // The structured log is in memory that only the server's own account in its container can read.
  const read = (what: string, ...args: string[]) => {
    const { status, stdout, stderr } = spawnSync("docker", args, { encoding: "utf8", maxBuffer: 64 * 1024 * 1024, timeout: 30000 });
    assert.equal(status, 0, `could not read the ${what}`);
    return stdout + stderr;
  };
  const text = read("console", "logs", "maktab-login");
  const structured = read("structured log", "exec", "maktab-login", "sh", "-c", "cat /logs/maktab.*.json");

  const seen: Record<string, number> = {};
  let started = 0;
  for (const line of structured.split("\n").filter(Boolean)) {
    let entry: Record<string, unknown> = {};
    try { entry = JSON.parse(line); } catch { assert.fail("a line of the structured log is not JSON"); }
    const { event, status, accepted, level, timestamp_ms } = entry;
    if (event === "telemetry.started") started++;
    if (typeof event !== "string" || !event.startsWith("live.oidc.")) continue;
    assert.ok(/^live\.oidc\.(login|callback|logout)$/.test(event) && typeof status === "number", "an unknown sign-in event");
    assert.deepEqual(Object.keys(entry).sort(), ["accepted", "event", "level", "status", "timestamp_ms"], event + " has other fields");
    assert.ok(accepted === status < 400 && level === "INFO" && Number.isSafeInteger(timestamp_ms), event + " has a wrong value");
    seen[`${event} ${status}`] = (seen[`${event} ${status}`] ?? 0) + 1;
  }
  assert.equal(started, 1, "the structured log did not begin once");
  for (const key of new Set([...Object.keys(OUTCOMES), ...Object.keys(seen)])) {
    assert.equal(seen[key] ?? 0, OUTCOMES[key] ?? 0, `${key}: logged ${seen[key] ?? 0} times, expected ${OUTCOMES[key] ?? 0}`);
  }

  assert.ok(text.includes("listening on port"), "the console is not the server's");
  // Two cookies and four parameters for each way through the issuer are more than this.
  assert.ok(secrets.size >= 40, `only ${secrets.size} values to look for`);
  for (const [name, output] of [["console", text], ["structured log", structured]]) {
    const found = [...secrets, "alice", "mallory"].filter(value => output.includes(value)).length;
    assert.equal(found, 0, `the ${name} has ${found} values of a sign-in`);
  }
});
