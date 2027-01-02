// Signing in to a regional server and out again, with every step real but the issuer, which is
// login-issuer.ts. crates/maktab-server/tests/image/login.sh starts both. No session is made here.
import nodeTest, { after, before, type TestContext } from "node:test";
import { strict as assert } from "node:assert";
import { execFileSync, spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import type { IncomingHttpHeaders, ServerResponse } from "node:http";
import { createServer as createSite, request } from "node:https";
import { connect, type AddressInfo, type Socket } from "node:net";
import { join } from "node:path";
import { createServer } from "node:tls";
import { fileURLToPath } from "node:url";
import { inspect } from "node:util";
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

/** An error whose words are written in this file, with nothing of a request or an answer in them. */
class Told extends Error {}
/** The same as the message of an assertion. Node throws it as it is. To words alone it adds what was
    compared, and still says that it did not write the message. So every assertion gets its words here. */
const told = (words: string) => new Told(words);

/** What the tests were given or saw on the way, by kind: cookies, codes, what goes with them and
    who signed in. None of it may be in an output of the server, and none of it is printed here. */
type Seen = Map<string, Set<string>>;
type Way = "direct" | "browser";
/** Everybody whom the issuer can name. */
const SUBJECTS = ["alice", "bob", "mallory"];
const secrets: Seen = new Map([["subject", new Set(SUBJECTS)]]);
function secret(kind: string, value: string | null | undefined) {
  if (value) secrets.set(kind, (secrets.get(kind) ?? new Set()).add(value));
}
const cookieSeen = (name: string, value: string, way: Way) =>
  secret(`${name === FLOW_COOKIE ? "login cookie" : name === SESSION_COOKIE ? "session cookie" : "other cookie"}, ${way}`, value);
function secretsOf(address: string, way: Way) {
  let query: URLSearchParams;
  // The error of the parser has the whole address in it.
  try { query = new URL(address, ORIGIN).searchParams; } catch { throw new Told("an address cannot be read"); }
  for (const name of ["code", "state", "nonce", "code_challenge"]) secret(`${name}, ${way}`, query.get(name));
}
/** How many different values of each kind the tests below see: seven sign-ins begin without a
    browser and four in one. A kind that is missing here or there is a hole in the search. */
const COVERAGE: Record<string, number> = {
  subject: SUBJECTS.length, "session cookie, direct": 2, "session cookie, browser": 3,
  "session name, direct": 2, "session name, browser": 3,
  ...Object.fromEntries(["login cookie", "code", "state", "nonce", "code_challenge"].flatMap(kind =>
    [[`${kind}, direct`, 7], [`${kind}, browser`, 4]])),
};
const gaps = (seen: Seen) => [...new Set([...Object.keys(COVERAGE), ...seen.keys()])].flatMap(kind => {
  const have = seen.get(kind)?.size ?? 0, want = COVERAGE[kind] ?? 0;
  return have === want ? [] : [`${kind}: ${have} of ${want}`];
});
/** The kinds of which a value is in the output. */
const leaks = (output: string, seen: Seen) =>
  [...seen].filter(([, values]) => [...values].some(value => output.includes(value))).map(([kind]) => kind);

/** An error that is safe to print. Assertions compare cookies, addresses and bodies, and a browser
    says where it was going, so only words written in this file, the kind of error and the place
    are kept. */
function safe(error: unknown) {
  const { name = "Error", message = "", stack = "" } = (error ?? {}) as Error;
  const words = error instanceof Told ? message : name === "AssertionError" ? "an assertion failed" : `${/^[\w.]{1,40}$/.test(name) ? name : "Error"}, details withheld`;
  const places = stack.split("\n").flatMap(line => /^\s+at .*\blogin\.ts:(\d+:\d+)\)?$/.exec(line)?.[1] ?? []);
  const clean = new Error(words);
  clean.stack = [words, ...places.map(place => "    at login.ts:" + place)].join("\n");
  return clean;
}
const guarded = <T extends unknown[]>(fn: (...given: T) => unknown) => async (...given: T) => {
  try { await fn(...given); } catch (error) { throw safe(error); }
};
const test = (name: string, fn: (t: TestContext) => Promise<void>) => nodeTest(name, guarded(fn));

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
before(guarded(async () => {
  front.listen(0, "127.0.0.1");
  await once(front, "listening");
  ports[HOST] = (front.address() as AddressInfo).port;
}));
after(guarded(() => {
  front.close();
  for (const socket of open) socket.destroy();
}));

/** In the throwaway database, as its administrator. */
const sql = (statement: string) => execFileSync("docker", ["compose", "-p", "maktab-login", "-f",
  fileURLToPath(new URL("compose.yaml", import.meta.url)), "exec", "-T", "db",
  "psql", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "maktab", "-qAtc", statement], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim();
const sessions = () => Number(sql("SELECT count(*) FROM web_sessions"));

type Answer = { status: number; headers: IncomingHttpHeaders; cookies: string[]; body: string };
/** One request that follows nothing. The certificate has to be of the test's authority and for this
    host. What goes wrong in a callback is outside of every test, so each one rejects instead, and
    never with the error itself. */
function wire(url: string, cookie?: string, method = "GET", headers: Record<string, string> = {}) {
  const { hostname, pathname, search } = new URL(url);
  return new Promise<Answer>((resolve, reject) => {
    const broken = () => reject(new Told("a request got no whole answer"));
    const req = request({
      host: "127.0.0.1", port: ports[hostname], servername: hostname, ca: file("ca.crt"), agent: false,
      method, path: pathname + search, headers: { host: hostname, ...cookie && { cookie }, ...headers }, timeout: 30000,
    }, res => {
      let body = "";
      res.setEncoding("utf8").on("data", part => { body += part; }).on("error", broken);
      try {
        for (const cookie of res.headers["set-cookie"] ?? []) {
          const [name, value] = cookie.split(";")[0].split("=");
          cookieSeen(name, value, "direct");
        }
        if (res.headers.location) secretsOf(res.headers.location, "direct");
        secret("session name, direct", res.headers["live-session"] as string | undefined);
      } catch (error) {
        reject(error instanceof Told ? error : new Told("an answer cannot be read"));
        req.destroy();
        return;
      }
      res.on("end", () => resolve({ status: res.statusCode!, headers: res.headers, cookies: res.headers["set-cookie"] ?? [], body }));
    });
    req.on("timeout", () => { reject(new Told("a request got no answer in time")); req.destroy(); });
    req.on("error", broken).end();
  });
}
/** What a browser would send back of a cookie that it was just given. */
function given(answer: Answer, name: string) {
  const set = answer.cookies.filter(cookie => cookie.startsWith(name + "="));
  assert.equal(set.length, 1, told(name));
  assert.ok(/^[\w-]+=[\w-]{43}; Secure; HttpOnly; Path=\/; SameSite=Lax$/.test(set[0]), told(name + " has another form"));
  return set[0].split(";")[0];
}
const expired = (name: string) => `${name}=; Secure; HttpOnly; Path=/; SameSite=Lax; Max-Age=0`;

/** As far as the way back from the issuer, which nobody has gone yet. */
async function begin(choice: string) {
  const start = await wire(LOGIN);
  assert.equal(start.status, 302, told(`the sign-in began with ${start.status}`));
  const flow = given(start, FLOW_COOKIE), to = start.headers.location!;
  assert.ok(to.startsWith(ISSUER + "/authorize?"), told("the server sends people to another address than the issuer's"));
  const page = await wire(to);
  assert.equal(page.status, 200, told("the issuer takes what the server asks"));
  const path = new RegExp(`href="([^"]+)">${choice}<`).exec(page.body)?.[1];
  assert.ok(path, told("the issuer's page has no such choice"));
  const chosen = await wire(ISSUER + path);
  assert.equal(chosen.status, 302, told(`the issuer answered the choice with ${chosen.status}`));
  assert.ok(chosen.headers.location!.startsWith(CALLBACK + "?"), told("the issuer sends people to another address than the server's"));
  return { flow, back: chosen.headers.location! };
}
/** Refused, with no session, and the sign-in that was under way is over. */
function refused(answer: Answer, status: number) {
  assert.equal(answer.status, status, told(`expected a refusal with ${status} and got ${answer.status}`));
  assert.deepEqual(answer.cookies, [expired(FLOW_COOKIE)], told("a refusal has to end the sign-in, and to set no other cookie"));
}
const account = (session?: string) => wire(ORIGIN + "/v1/live", session);

test("no failure shows what was asked or answered", async () => {
  const marker = "marker" + randomBytes(16).toString("hex");
  const hidden = (error: unknown, id: string) => {
    assert.ok(!inspect(error, { depth: null, showHidden: true }).includes(marker), told(`${id}: an error shows what it is about`));
  };
  let reply: (res: ServerResponse) => void = res => res.destroy();
  const site = createSite({ key: file("front.key"), cert: file("front.crt") }, (_, res) => reply(res));
  site.listen(0, "127.0.0.1");
  await once(site, "listening");
  const real = ports[HOST];
  ports[HOST] = (site.address() as AddressInfo).port;
  try {
    for (const [id, words, answer] of [
      ["broken-address", "an address cannot be read", res => res.writeHead(302, { location: `https://[${marker}?code=${marker}` }).end(marker)],
      ["cut-answer", "a request got no whole answer", res => { res.writeHead(200, { "content-length": "1000" }); res.write(marker, () => res.destroy()); }],
      ["no-answer", "a request got no whole answer", res => res.destroy()],
    ] as [string, string, (res: ServerResponse) => void][]) {
      reply = answer;
      const error = await wire(`${ORIGIN}/${marker}?state=${marker}`, "marker=" + marker)
        .then(() => assert.fail(told(`${id}: a broken answer was taken`)), (error: unknown) => error);
      assert.ok(error instanceof Told && error.message === words, told(`${id}: a broken answer fails in another way`));
      hidden(error, id);
      hidden(safe(error), id);
      assert.ok(safe(error).message === words, told(`${id}: a broken answer is printed in another way`));
    }
  } finally {
    ports[HOST] = real;
    site.closeAllConnections();
    site.close();
  }

  const thrown = (fn: () => void) => { try { fn(); } catch (error) { return error; } };
  const cases: [string, string, unknown][] = [
    ["equal-generated", "an assertion failed", thrown(() => assert.equal(marker, "another"))],
    ["deep-generated", "an assertion failed", thrown(() => assert.deepEqual({ [marker]: marker }, {}))],
    // Node adds the values to these words.
    ["equal-custom", "an assertion failed", thrown(() => assert.equal(marker, "another", "the words of a test"))],
    ["deep-custom", "an assertion failed", thrown(() => assert.deepEqual({ [marker]: marker }, {}, "the words of a test"))],
    ["equal-told", "the words of a test", thrown(() => assert.equal(marker, "another", told("the words of a test")))],
    ["deep-told", "the words of a test", thrown(() => assert.deepEqual({ [marker]: marker }, {}, told("the words of a test")))],
    ["invalid-url", "TypeError, details withheld", thrown(() => new URL(`https://[${marker}`))],
    ["error-cause-input", "Error, details withheld", Object.assign(Error(marker, { cause: Error(marker) }), { input: marker })],
    ["thrown-string", "Error, details withheld", marker],
    ["thrown-undefined", "Error, details withheld", undefined],
  ];
  for (const [id, words, error] of cases) {
    const shown = safe(error);
    assert.ok(shown.message === words, told(`${id}: an error is printed in another way`));
    assert.ok(shown.stack!.split("\n").every((line, i) => i ? /^ {4}at login\.ts:\d+:\d+$/.test(line) : line === words), told(`${id}: an error is printed with more than its place`));
    hidden(shown, id);
  }
});

test("the search of the logs misses no kind of value", async () => {
  // Made here, in the numbers that are expected of the real ones.
  const sample = (): Seen => new Map(Object.entries(COVERAGE).map(([kind, count]) =>
    [kind, new Set(Array.from({ length: count }, () => randomBytes(32).toString("base64url")))]));
  const whole = sample(), all = [...whole.values()].flatMap(values => [...values]);
  assert.deepEqual(gaps(whole), [], told("the whole sample has gaps"));
  assert.deepEqual(leaks('{"event":"live.oidc.login","status":302}', whole), [], told("a clean line is refused"));
  for (const [kind, values] of whole) {
    for (const value of values) assert.deepEqual(leaks(`before ${value} after`, whole), [kind], told(`${kind} is not found`));
    // As many values as before, but none of this kind.
    const moved = new Map(whole), other = [...whole.keys()].find(name => name !== kind)!;
    moved.delete(kind);
    moved.set(other, new Set([...whole.get(other)!, ...values]));
    assert.equal([...moved.values()].reduce((sum, { size }) => sum + size, 0), all.length);
    assert.ok(gaps(moved).includes(`${kind}: 0 of ${values.size}`), told(`nobody notices that ${kind} is missing`));
  }
  // Everybody whom the issuer and the database know.
  const people = (name: string, line: RegExp) => [...readFileSync(new URL(name, import.meta.url), "utf8").matchAll(line)].map(([, sub]) => sub);
  const known = people("login-issuer.ts", /\bsub: "([^"]+)"/g), seeded = people("login-seed.sql", /'https:\/\/auth\.qa\.hamzalabs\.dev','([^']+)'/g);
  assert.ok(seeded.length > 0 && seeded.every(sub => known.includes(sub)), told("the database and the issuer know different people"));
  assert.deepEqual([...new Set(known)].sort(), SUBJECTS, told("somebody is missing among those who are searched for"));
  assert.deepEqual(SUBJECTS.filter(sub => !leaks(`for ${sub} here`, secrets).includes("subject")), [], told("somebody is not found"));
});

test("a sign-in belongs to the browser that began it, and works once", async () => {
  const { flow, back } = await begin("alice"), stranger = await begin("alice"), had = sessions();
  refused(await wire(back), 400);
  refused(await wire(back, stranger.flow), 400);
  assert.equal(sessions(), had);

  const signedIn = await wire(back, flow);
  assert.equal(signedIn.status, 302, told(`the way back ended with ${signedIn.status}`));
  assert.equal(signedIn.headers.location, ORIGIN + "/", told("the way back leads to another address than the editor's"));
  assert.equal(signedIn.headers["cache-control"], "no-store");
  assert.ok(signedIn.cookies.includes(expired(FLOW_COOKIE)), told("the finished sign-in kept its cookie"));
  const session = given(signedIn, SESSION_COOKIE);
  assert.equal(sessions(), had + 1);
  const me = await account(session);
  assert.equal(me.status, 200);
  assert.equal(JSON.parse(me.body).subject, "alice", told("the session is somebody else's"));
  refused(await wire(back, flow), 400);
  assert.equal(sessions(), had + 1);

  // Another site cannot sign somebody out. The region itself can, and the handle is then worth nothing.
  const logout = ORIGIN + "/v1/live/logout", signout = ORIGIN + "/v1/live/signout";
  const name = me.headers["live-session"] as string;
  assert.ok(/^[\w-]{43}$/.test(name ?? ""), told("the session has no name, or one of another form"));
  assert.ok(!session.includes(name), told("the name of the session is its handle"));
  for (const origin of [{}, { origin: `https://${other}.maktab.qa.hamzalabs.dev` }]) {
    assert.equal((await wire(logout, session, "POST", origin)).status, 403);
    assert.equal((await wire(signout, session, "POST", { "live-session": name, ...origin })).status, 403);
  }
  // The request of the panel names one session, and ends that or none. Another sign-in of the same
  // account stays, and no answer takes a cookie from the browser.
  const later = await begin("alice"), newer = given(await wire(later.back, later.flow), SESSION_COOKIE);
  const newest = (await account(newer)).headers["live-session"] as string;
  assert.notEqual(newest, name, told("two sessions have one name"));
  const ends = (cookie: string | undefined, named: Record<string, string>) => wire(signout, cookie, "POST", { origin: ORIGIN, ...named });
  for (const [cookie, named, status] of [[session, {}, 400], [undefined, { "live-session": name }, 401], [newer, { "live-session": name }, 412]] as const) {
    const answer = await ends(cookie, named);
    assert.equal(answer.status, status, told(`expected a refused sign-out with ${status} and got ${answer.status}`));
    assert.deepEqual(answer.cookies, [], told("a refused sign-out touched a cookie"));
  }
  assert.deepEqual([(await account(session)).status, (await account(newer)).status], [200, 200]);
  const gone = await ends(newer, { "live-session": newest });
  assert.equal(gone.status, 204, told(`the sign-out of one session ended with ${gone.status}`));
  assert.deepEqual(gone.cookies, [], told("the sign-out of one session touched a cookie"));
  assert.equal((await account(newer)).status, 401);
  assert.equal((await account(session)).status, 200);
  const signedOut = await wire(logout, session, "POST", { origin: ORIGIN });
  assert.equal(signedOut.status, 204);
  assert.deepEqual(signedOut.cookies, [expired(SESSION_COOKIE)], told("signing out has to end the session's cookie, and nothing else"));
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
    assert.equal(start.headers.location, undefined, told("a refused sign-in led somewhere"));
    assert.deepEqual(start.cookies, [], told("a refused sign-in set a cookie"));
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
  t.after(guarded(() => browser.close()));
  const wrong: string[] = [];
  const person = async () => {
    const context = await browser.newContext({ locale: "en-US", viewport: { width: 1280, height: 800 }, ignoreHTTPSErrors: true });
    context.setDefaultTimeout(30000);
    context.on("weberror", () => wrong.push("an error in a page"));
    context.on("request", req => {
      // No test would catch what this throws.
      try {
        const { protocol, origin } = new URL(req.url());
        if ([ORIGIN, ISSUER].includes(origin)) secretsOf(req.url(), "browser");
        if (/^(https?|wss?):$/.test(protocol) && ![ORIGIN, ISSUER].includes(origin)) wrong.push("a request to another origin");
      } catch { wrong.push("a request to an address that cannot be read"); }
    });
    context.on("response", res => secret("session name, browser", res.headers()["live-session"]));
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
    for (const { name, value } of cookies) cookieSeen(name, value, "browser");
    return cookies.find(cookie => cookie.name === SESSION_COOKIE);
  };
  /** On the issuer's page, before anybody is chosen: only now the browser has the login's cookie. */
  const underway = async (context: BrowserContext, page: Page) => {
    await page.waitForURL(url => url.origin === ISSUER && url.pathname === "/authorize");
    secretsOf(page.url(), "browser");
    const flow = (await context.cookies(ORIGIN)).filter(cookie => cookie.name === FLOW_COOKIE);
    assert.equal(flow.length, 1, told("the browser has no cookie of the sign-in that is under way"));
    cookieSeen(FLOW_COOKIE, flow[0].value, "browser");
  };
  /** From the panel, over the issuer's page, to the editor in the tab that this opened. */
  const signIn = async (context: BrowserContext, name: string) => {
    const page = await visit(context);
    assert.equal(await status(page, "/v1/live"), 401);
    // One of a session that has ended may still be there.
    const before = await session(context);
    await panel(page);
    const [tab] = await Promise.all([context.waitForEvent("page"), page.getByRole("link", { name: "Sign in", exact: true }).click()]);
    await underway(context, tab);
    await tab.getByRole("link", { name, exact: true }).click();
    await tab.locator("#main-workspace").waitFor();
    assert.equal(tab.url(), ORIGIN + "/", told("the sign-in ended at another address than the editor's"));
    const cookie = await session(context);
    assert.ok(cookie, told("the sign-in left no session"));
    assert.notEqual(cookie.value, before?.value, told("the sign-in left the session of before"));
    assert.deepEqual([cookie.domain, cookie.path, cookie.secure, cookie.httpOnly, cookie.sameSite], [HOST, "/", true, true, "Lax"],
      told("the session's cookie has other limits"));
    assert.ok(!(await context.cookies(ORIGIN)).some(left => left.name === FLOW_COOKIE), told("the finished sign-in kept its cookie"));
    assert.equal(await tab.evaluate(() => document.cookie), "", told("a page can read a cookie"));
    assert.equal(await tab.evaluate(async () => (await (await fetch("/v1/live")).json()).subject), name, told("the session is somebody else's"));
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
  await underway(bobBrowser, removed);
  const [denied] = await Promise.all([
    removed.waitForResponse(res => res.url().startsWith(CALLBACK + "?")),
    removed.getByRole("link", { name: "bob", exact: true }).click(),
  ]);
  assert.equal(denied.status(), 403);
  assert.equal(sessions(), had);
  assert.equal(await status(alice, "/v1/live"), 200, told("nobody else is out"));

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
  assert.equal(new URL(alice.url()).hash, "", told("the address still names the document"));
  assert.equal(await fields(alice).count(), 0);
  assert.equal((await session(aliceBrowser))?.value, kept.value, told("signing out changed the browser's cookie"));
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
  assert.equal(wrong.length, 0, told(`went wrong in the browser: ${wrong.join(", ")}`));
});

/** How often the tests above sign in, come back and sign out, by what the server answers. */
const OUTCOMES: Record<string, number> = {
  "live.oidc.login 302": 11, "live.oidc.login 403": 1,
  "live.oidc.callback 302": 5, "live.oidc.callback 400": 3, "live.oidc.callback 403": 5,
  "live.oidc.logout 204": 3, "live.oidc.logout 400": 1, "live.oidc.logout 401": 1, "live.oidc.logout 403": 4, "live.oidc.logout 412": 1,
};

test("the server's logs say that people came and went, and nothing about them", async () => {
  // The structured log is in memory that only the server's own account in its container can read.
  const read = (what: string, ...args: string[]) => {
    const { status, stdout, stderr } = spawnSync("docker", args, { encoding: "utf8", maxBuffer: 64 * 1024 * 1024, timeout: 30000 });
    assert.equal(status, 0, told(`could not read the ${what}`));
    return stdout + stderr;
  };
  const text = read("console", "logs", "maktab-login");
  const structured = read("structured log", "exec", "maktab-login", "sh", "-c", "cat /logs/maktab.*.json");

  const seen: Record<string, number> = {};
  let started = 0;
  for (const line of structured.split("\n").filter(Boolean)) {
    let entry: Record<string, unknown> = {};
    try { entry = JSON.parse(line); } catch { assert.fail(told("a line of the structured log is not JSON")); }
    const { event, status, accepted, level, timestamp_ms } = entry;
    if (event === "telemetry.started") started++;
    if (typeof event !== "string" || !event.startsWith("live.oidc.")) continue;
    assert.ok(/^live\.oidc\.(login|callback|logout)$/.test(event) && typeof status === "number", told("an unknown sign-in event"));
    assert.deepEqual(Object.keys(entry).sort(), ["accepted", "event", "level", "status", "timestamp_ms"], told(event + " has other fields"));
    assert.ok(accepted === status < 400 && level === "INFO" && Number.isSafeInteger(timestamp_ms), told(event + " has a wrong value"));
    seen[`${event} ${status}`] = (seen[`${event} ${status}`] ?? 0) + 1;
  }
  assert.equal(started, 1, told("the structured log did not begin once"));
  for (const key of new Set([...Object.keys(OUTCOMES), ...Object.keys(seen)])) {
    assert.equal(seen[key] ?? 0, OUTCOMES[key] ?? 0, told(`${key}: logged ${seen[key] ?? 0} times, expected ${OUTCOMES[key] ?? 0}`));
  }

  assert.ok(text.includes("listening on port"), told("the console is not the server's"));
  const missed = gaps(secrets);
  assert.equal(missed.length, 0, told(`not the values that were expected: ${missed.join("; ")}`));
  for (const [name, output] of [["console", text], ["structured log", structured]]) {
    const found = leaks(output, secrets);
    assert.equal(found.length, 0, told(`the ${name} has values of a sign-in: ${found.join("; ")}`));
  }
});
